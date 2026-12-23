//! Checks the file that the slicer made: that it's complete, that it has the parts that were asked
//! for in the right places, and that it was made with the chosen settings. An ending without an error
//! doesn't prove any of that.

use crate::{
    engine::{Profile, ROOM},
    presets::Settings,
    toolpath::{self, BadPath, Toolpath},
};
use md5::{Digest as _, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use studio_mesh::{
    Bounds, MeshError, Package, PackageLimits,
    xml::{self, children, number, only, whole},
};
use studio_worker::Failure;

/// Where the instructions for the printer are in it.
pub const INSTRUCTIONS: &str = "Metadata/plate_1.gcode";
const MODEL: &str = "3D/3dmodel.model";
const CONFIG: usize = 2 * 1024 * 1024;

const LIMITS: PackageLimits = PackageLimits {
    packed: 128 * 1024 * 1024,
    part: toolpath::MAX_BYTES,
    unpacked: 640 * 1024 * 1024,
    sliced: true,
};

const CORE: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const PRODUCTION: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CONTENT_TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const MODEL_LINK: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
const CODE_LINK: &str = "http://schemas.bambulab.com/package/2021/gcode";

/// A part that was given to the slicer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Given {
    pub triangles: usize,
    pub bounds: Bounds,
}

/// What the slicer says about the plate, next to the file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlateReport {
    pub id: i64,
    pub warning_message: String,
    pub triangle_count: usize,
    /// In seconds. It's spelled this way there.
    pub total_predication: f64,
    pub filaments: Vec<UsedFilament>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UsedFilament {
    pub id: i64,
    pub filament_id: String,
    pub total_used_g: f64,
    pub main_used_g: f64,
}

/// The slicer's estimates, and what's in the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub seconds: f64,
    pub grams: f64,
    pub metres: f64,
    pub layers: usize,
    pub parts: usize,
    /// Of all parts together.
    pub bounds: Bounds,
}

type Result<T> = std::result::Result<T, Failure>;

/// Completes the sentence "The slicer's file isn't what Studio expects, so it wasn't kept: …".
fn odd(reason: &str) -> Failure {
    Failure::refused(format!(
        "The slicer's file isn't what Studio expects, so it wasn't kept: {reason}."
    ))
}

fn need(ok: bool, reason: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(odd(reason)) }
}

fn bad(error: MeshError) -> Failure {
    match error {
        MeshError::ThreeMf(reason) => odd(reason),
        other => odd(&other.to_string()),
    }
}

const PARTS: &str = "it doesn't have the parts that were asked for, in their places";
const SETTINGS: &str = "it wasn't made with the chosen settings";
const FILAMENT: &str = "it doesn't use the chosen filament";
const LINKS: &str = "its parts aren't linked the way they should be";
const ESTIMATES: &str = "its estimates contradict each other";
const DAMAGED: &str = "part of it is damaged";

/// The one child with this name.
fn single<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    let mut found = children(node).filter(|child| child.has_tag_name(name));
    found.next().filter(|_| found.next().is_none())
}

/// The `key="value"` lines right under an element.
fn fields(node: roxmltree::Node<'_, '_>, name: &str) -> Result<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    for item in children(node).filter(|item| item.has_tag_name(name)) {
        let (Some(key), value) = (item.attribute("key"), item.attribute("value")) else {
            continue;
        };
        let value = value.filter(|_| item.attributes().len() == 2);
        let value = value.ok_or_else(|| odd(DAMAGED))?;
        let again = found.insert(key.to_owned(), value.to_owned());
        need(again.is_none(), DAMAGED)?;
    }
    Ok(found)
}

fn object(package: &mut Package<'_>, name: &str) -> Result<Map<String, Value>> {
    let bytes = package.read(name, CONFIG).map_err(bad)?;
    serde_json::from_slice(&bytes).map_err(|_| odd(DAMAGED))
}

/// The links in a `.rels` file: what for, and where to. All of them have to stay inside.
fn links(package: &mut Package<'_>, name: &str) -> Result<BTreeSet<(String, String)>> {
    let bytes = package.read(name, CONFIG).map_err(bad)?;
    let document = xml::parse(&bytes).map_err(bad)?;
    let root = document.root_element();
    need(root.has_tag_name((RELATIONSHIPS, "Relationships")), LINKS)?;
    let mut links = BTreeSet::new();
    for item in children(root) {
        let target = item.attribute("Target").and_then(|t| t.strip_prefix('/'));
        let target = target.filter(|target| package.contains(target));
        let kind = item.attribute("Type");
        let plain = item.has_tag_name((RELATIONSHIPS, "Relationship"))
            && item.attribute("TargetMode").is_none();
        let (Some(target), Some(kind), true) = (target, kind, plain) else {
            return Err(odd(LINKS));
        };
        links.insert((kind.to_owned(), target.to_owned()));
    }
    Ok(links)
}

fn check_root(package: &mut Package<'_>) -> Result<()> {
    let bytes = package.read("[Content_Types].xml", CONFIG).map_err(bad)?;
    let types = xml::parse(&bytes).map_err(bad)?;
    need(
        types.root_element().has_tag_name((CONTENT_TYPES, "Types")),
        DAMAGED,
    )?;
    let code = children(types.root_element()).any(|item| {
        item.attribute("Extension") == Some("gcode")
            && item.attribute("ContentType") == Some("text/x.gcode")
    });
    let root = links(package, "_rels/.rels")?;
    let models = root.iter().filter(|(kind, _)| kind == MODEL_LINK);
    let models: Vec<_> = models.map(|(_, target)| &target[..]).collect();
    let code_link = links(package, "Metadata/_rels/model_settings.config.rels")?;
    let code_link = Vec::from_iter(code_link) == [(CODE_LINK.to_owned(), INSTRUCTIONS.to_owned())];
    let only_code = package.names().filter(|name| name.ends_with(".gcode"));
    let only_code = only_code.eq([INSTRUCTIONS]);
    need(code && models == [MODEL] && code_link && only_code, LINKS)
}

/// The first three rows of a 4×4 matrix, from a 3MF's twelve numbers.
type Matrix = [[f64; 4]; 3];

fn matrix(text: Option<&str>) -> Result<Matrix> {
    let Some(text) = text else {
        return Ok(std::array::from_fn(|row| {
            std::array::from_fn(|column| f64::from(row == column))
        }));
    };
    let numbers: std::result::Result<Vec<f64>, _> = text
        .split_ascii_whitespace()
        .map(|part| number(Some(part), 1e6))
        .collect();
    let numbers: [f64; 12] = numbers.map_err(bad)?.try_into().map_err(|_| odd(DAMAGED))?;
    // It lists the columns one after the other.
    Ok(std::array::from_fn(|row| {
        std::array::from_fn(|column| numbers[column * 3 + row])
    }))
}

fn apply(matrix: &Matrix, [x, y, z]: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row[0] * x + row[1] * y + row[2] * z + row[3])
}

/// The size and place of a mesh.
fn measure(node: roxmltree::Node<'_, '_>, place: impl Fn([f64; 3]) -> [f64; 3]) -> Result<Given> {
    let damaged = || odd(DAMAGED);
    let mesh = only(node, (CORE, "mesh")).ok_or_else(damaged)?;
    let vertices = only(mesh, (CORE, "vertices")).ok_or_else(damaged)?;
    let triangles = only(mesh, (CORE, "triangles")).ok_or_else(damaged)?;
    let mut points = Vec::new();
    for vertex in children(vertices) {
        let part = |name: &str| number(vertex.attribute(name), 1e6).map_err(bad);
        points.push(place([part("x")?, part("y")?, part("z")?]));
    }
    let (mut count, mut bounds) = (0, None::<Bounds>);
    for triangle in children(triangles) {
        for corner in ["v1", "v2", "v3"] {
            let corner = whole(
                triangle.attribute(corner),
                0,
                points.len().saturating_sub(1),
            );
            let point = points[corner.map_err(bad)?];
            let point = Bounds {
                min: point,
                max: point,
            };
            bounds = Some(bounds.map_or(point, |bounds| bounds.with(&point)));
        }
        count += 1;
    }
    Ok(Given {
        triangles: count,
        bounds: bounds.ok_or_else(damaged)?,
    })
}

/// Every part in the file, where it's going to be printed.
fn placed_parts(package: &mut Package<'_>) -> Result<Vec<Given>> {
    let damaged = || odd(DAMAGED);
    let bytes = package.read(MODEL, LIMITS.part).map_err(bad)?;
    let document = xml::parse(&bytes).map_err(bad)?;
    let root = document.root_element();
    let millimetres = root
        .attribute("unit")
        .is_none_or(|unit| unit == "millimeter");
    need(root.has_tag_name((CORE, "model")) && millimetres, DAMAGED)?;
    let resources = only(root, (CORE, "resources")).ok_or_else(damaged)?;
    let build = only(root, (CORE, "build")).ok_or_else(damaged)?;
    let mut objects = BTreeMap::new();
    for object in children(resources) {
        let again = objects.insert(object.attribute("id"), object);
        need(
            object.has_tag_name((CORE, "object")) && again.is_none(),
            DAMAGED,
        )?;
    }
    let (mut found, mut files) = (Vec::new(), BTreeSet::new());
    for item in children(build) {
        need(
            item.attribute("printable").is_none_or(|flag| flag == "1"),
            PARTS,
        )?;
        // Each object is there once.
        let object = objects.remove(&item.attribute("objectid"));
        let object = object.ok_or_else(|| odd(PARTS))?;
        let outer = matrix(item.attribute("transform"))?;
        let Some(components) = only(object, (CORE, "components")) else {
            found.push(measure(object, |point| apply(&outer, point))?);
            continue;
        };
        let component = only(components, (CORE, "component")).ok_or_else(damaged)?;
        let inner = matrix(component.attribute("transform"))?;
        let file = component.attribute((PRODUCTION, "path"));
        let file = file.and_then(|file| file.strip_prefix('/'));
        let file = file.filter(|file| file.starts_with("3D/Objects/") && package.contains(file));
        let file = file.ok_or_else(|| odd(LINKS))?.to_owned();
        let bytes = package.read(&file, LIMITS.part).map_err(bad)?;
        let part = xml::parse(&bytes).map_err(bad)?;
        let resources = only(part.root_element(), (CORE, "resources")).ok_or_else(damaged)?;
        let wanted = component.attribute("objectid");
        let mut meshes = children(resources).filter(|object| object.attribute("id") == wanted);
        let mesh = meshes.next().ok_or_else(damaged)?;
        found.push(measure(mesh, |point| apply(&outer, apply(&inner, point)))?);
        files.insert((MODEL_LINK.to_owned(), file));
    }
    need(objects.is_empty(), PARTS)?;
    if !files.is_empty() {
        let linked = links(package, "3D/_rels/3dmodel.model.rels")?;
        need(linked == files, LINKS)?;
    }
    Ok(found)
}

/// Whether these are the same parts in the same places.
fn same_parts(given: &[Given], found: &[Given]) -> bool {
    // The slicer turns the numbers into others and back.
    const ROOM: f64 = 0.025;
    let mut left = found.to_vec();
    let all = given.iter().all(|part| {
        let same = |other: &Given| {
            let near =
                |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= ROOM);
            part.triangles == other.triangles
                && near(part.bounds.min, other.bounds.min)
                && near(part.bounds.max, other.bounds.max)
        };
        let position = left.iter().position(same);
        position
            .map(|position| left.swap_remove(position))
            .is_some()
    });
    all && left.is_empty()
}

/// What the slicer noted about each part. It repairs meshes without asking, which shows here.
fn check_part_notes(package: &mut Package<'_>, given: &[Given]) -> Result<()> {
    let bytes = package.read("Metadata/model_settings.config", LIMITS.part);
    let bytes = bytes.map_err(bad)?;
    let document = xml::parse(&bytes).map_err(bad)?;
    let root = document.root_element();
    let is = |fields: &BTreeMap<String, String>, key: &str, value: &str| {
        fields.get(key).is_some_and(|found| found == value)
    };
    let plate = single(root, "plate").ok_or_else(|| odd(DAMAGED))?;
    let plate = fields(plate, "metadata")?;
    let right_plate = is(&plate, "plater_id", "1")
        && is(&plate, "gcode_file", INSTRUCTIONS)
        && is(&plate, "filament_maps", "1");
    need(root.has_tag_name("config") && right_plate, SETTINGS)?;
    let mut counts = Vec::new();
    for object in children(root).filter(|node| node.has_tag_name("object")) {
        need(is(&fields(object, "metadata")?, "extruder", "1"), FILAMENT)?;
        let part = single(object, "part").ok_or_else(|| odd(PARTS))?;
        let stats = single(part, "mesh_stat").ok_or_else(|| odd(PARTS))?;
        let untouched = [
            "edges_fixed",
            "degenerate_facets",
            "facets_removed",
            "facets_reversed",
            "backwards_edges",
        ];
        let untouched = untouched
            .iter()
            .all(|key| stats.attribute(*key) == Some("0"));
        let normal = part.attribute("subtype") == Some("normal_part");
        need(untouched && normal, PARTS)?;
        counts.push(whole(stats.attribute("face_count"), 1, usize::MAX).map_err(bad)?);
    }
    counts.sort_unstable();
    let mut expected: Vec<_> = given.iter().map(|part| part.triangles).collect();
    expected.sort_unstable();
    need(counts == expected, PARTS)
}

/// Whether the slicer really used the settings that were chosen. The names of the presets alone
/// don't prove it.
fn check_settings(found: &Map<String, Value>, profile: &Profile) -> Result<()> {
    let expected = [
        ("printer_model", json!(profile.machine)),
        ("printer_variant", json!("0.4")),
        ("nozzle_diameter", json!(["0.4"])),
        ("default_nozzle_volume_type", json!(["Standard"])),
        ("printer_settings_id", json!(profile.presets.machine)),
        ("print_settings_id", json!(profile.presets.process)),
        ("filament_settings_id", json!([profile.presets.filament])),
        ("filament_type", json!([profile.material])),
        ("curr_bed_type", json!(profile.bed)),
        ("printable_height", json!("256")),
        (
            "printable_area",
            json!(["0x0", "256x0", "256x256", "0x256"]),
        ),
        ("bed_exclude_area", json!([])),
        ("gcode_flavor", json!("marlin")),
        ("enable_support", json!("0")),
        ("layer_height", json!("0.2")),
    ];
    let echoed: [(&Settings, &[&str]); 3] = [
        (
            &profile.machine_settings,
            &[
                "machine_start_gcode",
                "machine_end_gcode",
                "layer_change_gcode",
                "change_filament_gcode",
                "retraction_length",
            ],
        ),
        (
            &profile.process_settings,
            &[
                "initial_layer_print_height",
                "wall_loops",
                "sparse_infill_density",
                "spiral_mode",
                "enable_support",
                "brim_width",
                "default_acceleration",
                "inner_wall_speed",
                "internal_solid_infill_speed",
                "outer_wall_acceleration",
                "outer_wall_speed",
                "overhang_1_4_speed",
                "overhang_2_4_speed",
                "overhang_3_4_speed",
                "prime_tower_brim_width",
                "prime_tower_width",
                "sparse_infill_pattern",
                "sparse_infill_speed",
                "top_surface_speed",
            ],
        ),
        (
            &profile.filament_settings,
            &[
                "filament_flow_ratio",
                "nozzle_temperature",
                "nozzle_temperature_initial_layer",
                "textured_plate_temp",
                "textured_plate_temp_initial_layer",
                "filament_max_volumetric_speed",
                "filament_density",
            ],
        ),
    ];
    let known = expected
        .iter()
        .all(|(key, value)| found.get(*key) == Some(value));
    let same = echoed.iter().all(|(settings, keys)| {
        keys.iter()
            .all(|key| settings.contains_key(*key) && found.get(*key) == settings.get(*key))
    });
    need(known && same, SETTINGS)
}

/// A number written as text, no larger than `most`.
fn amount(text: Option<&str>, most: f64) -> Result<f64> {
    let amount = number(text, most).map_err(bad)?;
    need(amount >= 0.0, ESTIMATES)?;
    Ok(amount)
}

/// Checks a sliced file from top to bottom. `given` are the parts that were sent, and `report` is
/// what the slicer said about it. Returns the fingerprint of the instructions and their moves too.
pub fn check(
    bytes: &[u8],
    report: &PlateReport,
    profile: &Profile,
    given: &[Given],
    version: &str,
) -> Result<(Summary, String, Toolpath)> {
    let mut package = Package::open_within(bytes, &LIMITS).map_err(bad)?;
    let package = &mut package;
    check_root(package)?;
    let found = placed_parts(package)?;
    need(same_parts(given, &found), PARTS)?;
    check_part_notes(package, given)?;
    let settings = object(package, "Metadata/project_settings.config")?;
    check_settings(&settings, profile)?;

    let info = package.read("Metadata/slice_info.config", CONFIG);
    let info = info.map_err(bad)?;
    let info = xml::parse(&info).map_err(bad)?;
    let one = |name: &str| single(info.root_element(), name).ok_or_else(|| odd(DAMAGED));
    let header = fields(one("header")?, "header_item")?;
    let made_by = |key: &str, value: &str| header.get(key).is_some_and(|found| found == value);
    need(
        made_by("X-BBL-Client-Type", "slicer") && made_by("X-BBL-Client-Version", version),
        "another program made it",
    )?;
    let plate = one("plate")?;
    let facts = fields(plate, "metadata")?;
    let is = |key: &str, value: &str| facts.get(key).is_some_and(|found| found == value);
    need(is("outside", "false"), "something is outside the bed")?;
    let expected = is("index", "1")
        && is("nozzle_diameters", "0.4")
        && is("filament_maps", "1")
        && is("pause_count", "0")
        && is("support_used", "false");
    need(expected, SETTINGS)?;

    let triangles: usize = found.iter().map(|part| part.triangles).sum();
    need(report.triangle_count == triangles, PARTS)?;
    let (grams, metres) = check_filament(package, &settings, profile, report, plate, found.len())?;
    let seconds = report.total_predication;
    let text = |key: &str| facts.get(key).map(String::as_str);
    let month = 30.0 * 86_400.0;
    let agree = (1.0..=month).contains(&seconds)
        && (seconds - amount(text("prediction"), month)?).abs() <= 2.0
        && (grams - amount(text("weight"), 1e6)?).abs() <= 0.015;
    need(agree, ESTIMATES)?;

    let code = package.read(INSTRUCTIONS, LIMITS.part).map_err(bad)?;
    let sum = package.read(&format!("{INSTRUCTIONS}.md5"), 64);
    let sum = String::from_utf8_lossy(&sum.map_err(bad)?).to_lowercase();
    need(sum == crate::hex(&Md5::digest(&code)), DAMAGED)?;
    // The rest was read above. This finds damage in what wasn't.
    let others: Vec<_> = package.names().map(str::to_owned).collect();
    for name in others {
        package.read(&name, LIMITS.part).map_err(bad)?;
    }
    let path = read_moves(&code, version, found.len())?;
    let bounds = found.iter().map(|part| part.bounds);
    let bounds = bounds.reduce(|a, b| a.with(&b)).ok_or_else(|| odd(PARTS))?;
    let top = path.layers.last().map_or(0.0, |layer| layer.z);
    need(
        (top - bounds.max[2]).abs() <= 0.25,
        "its layers end at another height than its parts",
    )?;
    let summary = Summary {
        seconds,
        grams,
        metres,
        layers: path.layers.len(),
        parts: found.len(),
        bounds,
    };
    Ok((summary, crate::hash(&code), path))
}

/// The moves in a sliced file from the library, to show them. It was checked from top to bottom when
/// it was made, so this only makes sure that the moves are still the same.
pub fn open_slice(bytes: &[u8]) -> Result<Toolpath> {
    let mut package = Package::open_within(bytes, &LIMITS).map_err(bad)?;
    let info = package.read("Metadata/slice_info.config", CONFIG);
    let info = info.map_err(bad)?;
    let info = xml::parse(&info).map_err(bad)?;
    let header = single(info.root_element(), "header").ok_or_else(|| odd(DAMAGED))?;
    let header = fields(header, "header_item")?;
    let version = header.get("X-BBL-Client-Version");
    let version = version.ok_or_else(|| odd(DAMAGED))?;
    let parts = placed_parts(&mut package)?.len();
    let code = package.read(INSTRUCTIONS, LIMITS.part).map_err(bad)?;
    read_moves(&code, version, parts)
}

fn read_moves(code: &[u8], version: &str, parts: usize) -> Result<Toolpath> {
    toolpath::read(code, version, parts).map_err(|error| match error {
        BadPath::Outside => odd("it prints outside the space that the printer has"),
        BadPath::TooLong => odd("it has more moves than Studio can show"),
        BadPath::Unknown(reason) => odd(&format!("{INSTRUCTIONS} can't be used, because {reason}")),
    })
}

/// Checks that one filament is used, everywhere the same. Returns its weight and length.
fn check_filament(
    package: &mut Package<'_>,
    settings: &Map<String, Value>,
    profile: &Profile,
    report: &PlateReport,
    plate: roxmltree::Node<'_, '_>,
    parts: usize,
) -> Result<(f64, f64)> {
    let one = |name: &str| single(plate, name).ok_or_else(|| odd(FILAMENT));
    let (filament, nozzle) = (one("filament")?, one("nozzle")?);
    let is = |key: &str, value: &str| filament.attribute(key) == Some(value);
    let nozzle_is = |key: &str, value: &str| nozzle.attribute(key) == Some(value);
    let notes = object(package, "Metadata/plate_1.json")?;
    let order = object(package, "Metadata/filament_sequence.json")?;
    let note = |key: &str, value: Value| notes.get(key) == Some(&value);
    let width = notes.get("nozzle_diameter").and_then(Value::as_f64);
    let colour = filament.attribute("color").unwrap_or_default();
    let boxes = notes.get("bbox_objects").and_then(Value::as_array);
    let right = note("version", json!(2))
        && note("bed_type", json!("textured_plate"))
        && note("first_extruder", json!(0))
        && note("filament_ids", json!([0]))
        && note("is_seq_print", json!(false))
        && note("filament_colors", json!([colour]))
        && settings.get("filament_colour") == Some(&json!([colour]))
        && width.is_some_and(|width| (width - 0.4).abs() < 1e-4)
        && is("id", "1")
        && is("type", &profile.material)
        && is("directly_used", "true")
        && is("tray_info_idx", &profile.filament_id)
        && is("nozzle_diameter", "0.40")
        && is("volume_type", "Standard")
        && is("used_for_object", "true")
        && is("used_for_support", "false")
        && nozzle_is("id", "0")
        && nozzle_is("extruder_id", "1")
        && nozzle_is("nozzle_diameter", "0.4")
        && nozzle_is("volume_type", "Standard")
        && Value::from(order)
            == json!({ "plate_1": {
                "nozzle_sequence": [0], "optimal_assignment": [0], "sequence": [1],
            } });
    need(right, FILAMENT)?;
    need(boxes.is_some_and(|boxes| boxes.len() == parts), PARTS)?;
    let [used] = &report.filaments[..] else {
        return Err(odd(FILAMENT));
    };
    need(
        used.id == 1 && used.filament_id == profile.filament_id,
        FILAMENT,
    )?;
    let grams = used.total_used_g;
    let agree = (1e-6..=1e6).contains(&grams)
        && (0.0..=grams + 0.001).contains(&used.main_used_g)
        && (grams - amount(filament.attribute("used_g"), 1e6)?).abs() <= 0.015;
    need(agree, ESTIMATES)?;
    Ok((grams, amount(filament.attribute("used_m"), 1e5)?))
}

/// Whether a part is completely in the space that the printer has.
pub fn fits(bounds: &Bounds) -> bool {
    const ROUNDING: f64 = 0.005;
    (0..3).all(|axis| bounds.min[axis] >= -ROUNDING && bounds.max[axis] <= ROOM[axis] + ROUNDING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::made_up;
    use studio_export::zip::pack;

    const VERSION: &str = "02.09.01.70";

    /// A sliced file before it's packed, and what goes with it.
    struct Made {
        files: BTreeMap<&'static str, String>,
        report: PlateReport,
        given: Vec<Given>,
        profile: Profile,
        /// Written instead of the right one.
        sum: Option<String>,
    }

    /// Two flat blocks of one layer, the way the slicer writes them.
    fn made() -> Made {
        let profile = made_up("PLA");
        let mut files = BTreeMap::new();
        files.insert(
            "[Content_Types].xml",
            format!(
                "<Types xmlns=\"{CONTENT_TYPES}\"><Default Extension=\"rels\" ContentType=\"r\"/>\
                 <Default Extension=\"gcode\" ContentType=\"text/x.gcode\"/></Types>"
            ),
        );
        let links = |links: &[(&str, &str)]| {
            let link = |(number, (kind, target)): (usize, &(&str, &str))| {
                format!("<Relationship Id=\"r{number}\" Type=\"{kind}\" Target=\"/{target}\"/>")
            };
            let links: String = links.iter().enumerate().map(link).collect();
            format!("<Relationships xmlns=\"{RELATIONSHIPS}\">{links}</Relationships>")
        };
        let picture = ("thumbnail", "Metadata/plate_1.png");
        files.insert("_rels/.rels", links(&[(MODEL_LINK, MODEL), picture]));
        files.insert("Metadata/plate_1.png", "a picture".to_owned());
        files.insert(
            "3D/_rels/3dmodel.model.rels",
            links(&[
                (MODEL_LINK, "3D/Objects/object_1.model"),
                (MODEL_LINK, "3D/Objects/object_2.model"),
            ]),
        );
        files.insert(
            "Metadata/_rels/model_settings.config.rels",
            links(&[(CODE_LINK, INSTRUCTIONS)]),
        );
        let block = |id: u32| {
            let corner = |n: u32| {
                let side = |bit: u32, size: f64| {
                    if n >> bit & 1 == 1 { size } else { -size }
                };
                let [x, y, z] = [side(0, 5.0), side(1, 5.0), side(2, 0.1)];
                format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>")
            };
            let corners: String = (0..8).map(corner).collect();
            let faces = [
                [0, 2, 1],
                [1, 2, 3],
                [4, 5, 6],
                [5, 7, 6],
                [0, 1, 4],
                [1, 5, 4],
                [2, 6, 3],
                [3, 6, 7],
                [0, 4, 2],
                [2, 4, 6],
                [1, 3, 5],
                [3, 7, 5],
            ];
            let face =
                |[a, b, c]: [u32; 3]| format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>");
            let faces: String = faces.into_iter().map(face).collect();
            format!(
                "<model unit=\"millimeter\" xmlns=\"{CORE}\"><resources><object id=\"{id}\">\
                 <mesh><vertices>{corners}</vertices><triangles>{faces}</triangles></mesh></object>\
                 </resources></model>"
            )
        };
        files.insert("3D/Objects/object_1.model", block(1));
        files.insert("3D/Objects/object_2.model", block(3));
        let object = |id: u32, file: u32, part: u32| {
            format!(
                "<object id=\"{id}\"><components><component p:path=\"/3D/Objects/object_{file}.model\" \
                 objectid=\"{part}\" transform=\"1 0 0 0 1 0 0 0 1 0 0 0.1\"/></components></object>"
            )
        };
        files.insert(
            MODEL,
            format!(
                "<model unit=\"millimeter\" xmlns=\"{CORE}\" xmlns:p=\"{PRODUCTION}\"><resources>{}{}\
                 </resources><build><item objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 20 20 0\" \
                 printable=\"1\"/><item objectid=\"4\" transform=\"0 1 0 -2 0 0 0 0 1 60 30 0\" \
                 printable=\"1\"/></build></model>",
                object(2, 1, 1),
                object(4, 2, 3)
            ),
        );
        let notes = |id: u32| {
            format!(
                "<object id=\"{id}\"><metadata key=\"extruder\" value=\"1\"/><metadata face_count=\"12\"/>\
                 <part id=\"1\" subtype=\"normal_part\"><mesh_stat face_count=\"12\" edges_fixed=\"0\" \
                 degenerate_facets=\"0\" facets_removed=\"0\" facets_reversed=\"0\" \
                 backwards_edges=\"0\"/></part></object>"
            )
        };
        files.insert(
            "Metadata/model_settings.config",
            format!(
                "<config>{}{}<plate><metadata key=\"plater_id\" value=\"1\"/><metadata \
                 key=\"gcode_file\" value=\"{INSTRUCTIONS}\"/><metadata key=\"filament_maps\" \
                 value=\"1\"/></plate></config>",
                notes(2),
                notes(4)
            ),
        );
        let mut settings = json!({
            "printer_model": "Printer", "printer_variant": "0.4", "nozzle_diameter": ["0.4"],
            "default_nozzle_volume_type": ["Standard"], "printer_settings_id": "Printer 0.4",
            "print_settings_id": "Standard", "filament_settings_id": ["PLA Basic"],
            "filament_type": ["PLA"], "curr_bed_type": "Textured PEI Plate",
            "printable_height": "256", "printable_area": ["0x0", "256x0", "256x256", "0x256"],
            "bed_exclude_area": [], "gcode_flavor": "marlin", "enable_support": "0",
            "layer_height": "0.2", "filament_colour": ["#112233"],
        });
        for part in [
            &profile.machine_settings,
            &profile.process_settings,
            &profile.filament_settings,
        ] {
            for (key, value) in part {
                settings[key] = value.clone();
            }
        }
        files.insert("Metadata/project_settings.config", settings.to_string());
        files.insert(
            "Metadata/slice_info.config",
            format!(
                "<config><header><header_item key=\"X-BBL-Client-Type\" value=\"slicer\"/><header_item \
                 key=\"X-BBL-Client-Version\" value=\"{VERSION}\"/></header><plate>\
                 <metadata key=\"index\" value=\"1\"/><metadata key=\"nozzle_diameters\" value=\"0.4\"/>\
                 <metadata key=\"prediction\" value=\"61\"/><metadata key=\"weight\" value=\"0.25\"/>\
                 <metadata key=\"pause_count\" value=\"0\"/><metadata key=\"outside\" value=\"false\"/>\
                 <metadata key=\"support_used\" value=\"false\"/><metadata key=\"filament_maps\" \
                 value=\"1\"/><filament id=\"1\" tray_info_idx=\"GFX00\" type=\"PLA\" color=\"#112233\" \
                 used_m=\"0.08\" used_g=\"0.25\" nozzle_diameter=\"0.40\" volume_type=\"Standard\" \
                 used_for_object=\"true\" used_for_support=\"false\" directly_used=\"true\"/>\
                 <nozzle id=\"0\" extruder_id=\"1\" nozzle_diameter=\"0.4\" volume_type=\"Standard\"/>\
                 </plate></config>"
            ),
        );
        files.insert(
            "Metadata/plate_1.json",
            json!({ "version": 2, "bed_type": "textured_plate", "first_extruder": 0,
                "filament_ids": [0], "is_seq_print": false, "filament_colors": ["#112233"],
                "nozzle_diameter": 0.4000000059604645, "bbox_objects": [{}, {}] })
            .to_string(),
        );
        files.insert(
            "Metadata/filament_sequence.json",
            json!({ "plate_1": { "nozzle_sequence": [0], "optimal_assignment": [0],
                "sequence": [1] } })
            .to_string(),
        );
        files.insert(
            INSTRUCTIONS,
            format!(
                "; BambuStudio {VERSION}\n; total layer number: 1\n; EXECUTABLE_BLOCK_START\nT0\n\
                 ; MACHINE_START_GCODE_END\nG90\nG21\nM83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n\
                 ; LAYER_HEIGHT: 0.2\n; OBJECT_ID: 8\nG1 X20 Y20 Z.2 F6000\n; FEATURE: Outer wall\n\
                 G1 X25 E.5 F1000\n; OBJECT_ID: 9\nG1 X60 Y30\nG1 X65 E.5\n\
                 ; MACHINE_END_GCODE_START\nT65535\n; EXECUTABLE_BLOCK_END\n"
            ),
        );
        let part = |min: [f64; 2], max: [f64; 2]| Given {
            triangles: 12,
            bounds: Bounds {
                min: [min[0], min[1], 0.0],
                max: [max[0], max[1], 0.2],
            },
        };
        Made {
            files,
            report: PlateReport {
                id: 1,
                warning_message: String::new(),
                triangle_count: 24,
                total_predication: 61.2,
                filaments: vec![UsedFilament {
                    id: 1,
                    filament_id: "GFX00".to_owned(),
                    total_used_g: 0.251,
                    main_used_g: 0.251,
                }],
            },
            // The second one is turned and twice as wide.
            given: vec![
                part([15.0, 15.0], [25.0, 25.0]),
                part([50.0, 25.0], [70.0, 35.0]),
            ],
            profile,
            sum: None,
        }
    }

    impl Made {
        fn packed(&self) -> Vec<u8> {
            let sum = crate::hex(&Md5::digest(&self.files[INSTRUCTIONS])).to_uppercase();
            let sum = self.sum.clone().unwrap_or(sum);
            let files = self
                .files
                .iter()
                .map(|(name, text)| (*name, text.as_bytes()));
            let sum = ("Metadata/plate_1.gcode.md5", sum.as_bytes());
            pack(&files.chain([sum]).collect::<Vec<_>>())
        }

        fn check(&self) -> std::result::Result<Summary, String> {
            let packed = self.packed();
            match check(&packed, &self.report, &self.profile, &self.given, VERSION) {
                Ok((summary, _, path)) => {
                    assert_eq!(open_slice(&packed).unwrap(), path);
                    Ok(summary)
                }
                Err(Failure::Refused(reason)) => Err(reason),
                Err(Failure::Io(error)) => panic!("{error}"),
            }
        }

        fn change(&mut self, file: &'static str, old: &str, new: &str) {
            let text = self.files.get_mut(file).unwrap();
            assert!(text.contains(old), "{file} has no {old}");
            *text = text.replacen(old, new, 1);
        }
    }

    #[test]
    fn a_file_with_everything_right_is_accepted() {
        let summary = made().check().unwrap();
        assert_eq!((summary.layers, summary.parts), (1, 2));
        assert_eq!(
            (summary.seconds, summary.grams, summary.metres),
            (61.2, 0.251, 0.08)
        );
        assert_eq!(summary.bounds.min, [15.0, 15.0, 0.0]);
        assert_eq!(summary.bounds.max, [70.0, 35.0, 0.2]);
    }

    #[test]
    fn a_file_with_anything_wrong_is_refused() {
        const NOTES: &str = "Metadata/model_settings.config";
        const USED: &str = "Metadata/project_settings.config";
        const INFO: &str = "Metadata/slice_info.config";
        const PLATE: &str = "Metadata/plate_1.json";
        const BLOCK: &str = "3D/Objects/object_1.model";
        for (file, old, new, reason) in [
            // Parts that are missing, moved, changed or repaired.
            (MODEL, "1 20 20 0", "1 20.1 20 0", PARTS),
            (MODEL, "printable=\"1\"", "printable=\"0\"", PARTS),
            (MODEL, "<item objectid=\"4\"", "<item objectid=\"2\"", PARTS),
            (MODEL, "0 0 1 0 0 0.1", "0 0 2 0 0 0.1", PARTS),
            (BLOCK, "<triangle v1=\"0\" v2=\"2\" v3=\"1\"/>", "", PARTS),
            (BLOCK, "v1=\"0\"", "v1=\"8\"", "out of range"),
            (NOTES, "facets_removed=\"0\"", "facets_removed=\"1\"", PARTS),
            (NOTES, "normal_part", "negative_part", PARTS),
            (
                NOTES,
                "face_count=\"12\" edges",
                "face_count=\"11\" edges",
                PARTS,
            ),
            (PLATE, "[{},{}]", "[{}]", PARTS),
            // Other settings than the ones that were chosen.
            (
                USED,
                "\"enable_support\":\"0\"",
                "\"enable_support\":\"1\"",
                SETTINGS,
            ),
            (USED, "process wall_loops", "process wall loops", SETTINGS),
            (USED, "filament nozzle_temperature\"", "240\"", SETTINGS),
            (USED, "machine machine_start_gcode", "M104 S300", SETTINGS),
            (USED, "\"Standard\",\"print", "\"Draft\",\"print", SETTINGS),
            (
                INFO,
                "key=\"pause_count\" value=\"0\"",
                "key=\"pause_count\" value=\"1\"",
                SETTINGS,
            ),
            (
                INFO,
                "key=\"support_used\" value=\"false\"",
                "key=\"support_used\" value=\"true\"",
                SETTINGS,
            ),
            (
                NOTES,
                "key=\"plater_id\" value=\"1\"",
                "key=\"plater_id\" value=\"2\"",
                SETTINGS,
            ),
            // Another filament, or not everywhere the same one.
            (
                NOTES,
                "key=\"extruder\" value=\"1\"",
                "key=\"extruder\" value=\"2\"",
                FILAMENT,
            ),
            (INFO, "GFX00", "GFX01", FILAMENT),
            (INFO, "color=\"#112233\"", "color=\"#000000\"", FILAMENT),
            (
                INFO,
                "used_for_support=\"false\"",
                "used_for_support=\"true\"",
                FILAMENT,
            ),
            (INFO, "extruder_id=\"1\"", "extruder_id=\"2\"", FILAMENT),
            (
                PLATE,
                "\"is_seq_print\":false",
                "\"is_seq_print\":true",
                FILAMENT,
            ),
            (
                "Metadata/filament_sequence.json",
                "\"sequence\":[1]",
                "\"sequence\":[1,2]",
                FILAMENT,
            ),
            // Estimates that can't both be right.
            (INFO, "value=\"61\"", "value=\"64\"", ESTIMATES),
            (INFO, "used_g=\"0.25\"", "used_g=\"0.35\"", ESTIMATES),
            (
                INFO,
                "key=\"weight\" value=\"0.25\"",
                "key=\"weight\" value=\"0.2\"",
                ESTIMATES,
            ),
            // Not from this slicer, or outside the bed.
            (INFO, VERSION, "02.09.02.00", "another program made it"),
            (
                INFO,
                "key=\"outside\" value=\"false\"",
                "key=\"outside\" value=\"true\"",
                "outside the bed",
            ),
            // Links to somewhere else.
            (
                "_rels/.rels",
                "/3D/3dmodel.model",
                "http://example.com/x",
                LINKS,
            ),
            (
                "3D/_rels/3dmodel.model.rels",
                "object_2.model",
                "object_3.model",
                LINKS,
            ),
            (
                "Metadata/_rels/model_settings.config.rels",
                "plate_1.gcode",
                "plate_1.json",
                LINKS,
            ),
            ("[Content_Types].xml", "text/x.gcode", "text/plain", LINKS),
            // Instructions that aren't what they should be.
            (
                INSTRUCTIONS,
                "G1 X65 E.5",
                "G1 X265 E.5",
                "outside the space",
            ),
            (
                INSTRUCTIONS,
                "G1 X65 E.5",
                "M600",
                "a command that isn't known",
            ),
            (
                INSTRUCTIONS,
                "; OBJECT_ID: 9",
                "; OBJECT_ID: 8",
                "every part",
            ),
            (
                INSTRUCTIONS,
                "T65535",
                "T1",
                "a filament that they shouldn't",
            ),
        ] {
            let mut made = made();
            made.change(file, old, new);
            let refused = made.check().unwrap_err();
            assert!(refused.contains(reason), "{file}: {new}: {refused}");
        }
    }

    #[test]
    fn what_goes_with_the_file_has_to_fit_too() {
        let refused = |change: fn(&mut Made)| {
            let mut made = made();
            change(&mut made);
            made.check().unwrap_err()
        };
        let wrong_sum = refused(|made| made.sum = Some("0".repeat(32)));
        assert!(wrong_sum.contains(DAMAGED));
        assert!(refused(|made| made.report.triangle_count = 23).contains(PARTS));
        assert!(refused(|made| made.report.total_predication = 70.0).contains(ESTIMATES));
        assert!(refused(|made| made.report.filaments.clear()).contains(FILAMENT));
        assert!(refused(|made| made.report.filaments[0].total_used_g = 0.3).contains(ESTIMATES));
        assert!(refused(|made| drop(made.given.pop())).contains(PARTS));
        assert!(refused(|made| made.given[1].bounds.max[0] = 80.0).contains(PARTS));
        let two = refused(|made| {
            let code = made.files[INSTRUCTIONS].clone();
            made.files.insert("Metadata/plate_2.gcode", code);
        });
        assert!(two.contains(LINKS), "{two}");
        let program = refused(|made| drop(made.files.insert("Metadata/run.exe", "MZ".to_owned())));
        assert!(program.contains("a program"), "{program}");
        // Another profile's settings don't fit this file.
        assert!(refused(|made| made.profile = made_up("PETG")).contains(SETTINGS));

        // A file that's cut off, or damaged somewhere that nothing else looks at.
        let good = made();
        let packed = good.packed();
        let check = |bytes: &[u8]| check(bytes, &good.report, &good.profile, &good.given, VERSION);
        assert!(check(&packed).is_ok());
        assert!(check(&packed[..packed.len() - 10]).is_err());
        let picture = packed.windows(9).position(|bytes| bytes == b"a picture");
        assert!(picture.is_none(), "it's packed");
        let mut refused = 0;
        for place in 0..packed.len() {
            let mut changed = packed.clone();
            changed[place] ^= 1;
            refused += usize::from(check(&changed).is_err());
        }
        // Dates and the like may change.
        assert!(
            refused * 10 > packed.len() * 9,
            "{refused} of {}",
            packed.len()
        );
    }
}
