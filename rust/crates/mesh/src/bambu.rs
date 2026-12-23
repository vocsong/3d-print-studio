//! Reads what Bambu Studio and Orca Slicer add to a 3MF: plates, part names and filaments.
//!
//! Only known, harmless values are used. Printer scripts and other settings stay in the original.

use crate::{
    Filament, Finding, MAX_OBJECTS, MeshError, Plate, Status, json,
    model::clean_name,
    package::{MAX_CONFIG, Package, bad, need},
    threemf::{Build, MAX_FILAMENTS, colour, material},
    xml::{self, children, whole},
};
use roxmltree::Node;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const LAYOUT: &str = "Metadata/model_settings.config";
const SETTINGS: &str = "Metadata/project_settings.config";
const ID_LIMIT: usize = i32::MAX as usize;
const DAMAGED: &str = "its Bambu Studio settings are damaged";
/// Filaments that parts can refer to by number. That has at most two digits.
const MAX_NUMBERED: usize = 99;

type Result<T> = std::result::Result<T, MeshError>;

#[derive(Default, Clone)]
struct Details {
    /// `Some(None)` if it's there but has no text.
    name: Option<Option<String>>,
    extruder: Option<Option<String>>,
    /// If it isn't a normal part.
    role: Option<String>,
}

#[derive(Default)]
pub(crate) struct Layout {
    pub(crate) plates: Vec<Plate>,
    pub(crate) settings: BTreeMap<&'static str, f64>,
    /// By position in the build list.
    plate_of: HashMap<usize, usize>,
    objects: HashMap<usize, Details>,
    /// One for each time the part is in the object. Copies share a number, and are in the same order
    /// as in the model.
    parts: HashMap<(usize, usize), Vec<Details>>,
    /// The filaments the slicer numbers from 1. `None` if one couldn't be read.
    filaments: Vec<Option<usize>>,
    /// How wide and deep the bed is, if the file says so.
    bed: Option<[f64; 2]>,
    /// Plates that the slicer laid out next to each other.
    laid_out: usize,
}

pub(crate) struct Part<'a> {
    pub(crate) name: Option<Option<&'a str>>,
    pub(crate) filament: Option<usize>,
    pub(crate) role: Option<String>,
}

/// Where a plate is on the slicer's screen.
pub(crate) struct Cell {
    pub(crate) away: [f64; 2],
    bed: [f64; 2],
}

impl Cell {
    /// Whether a place is closer to this plate than to the first one.
    pub(crate) fn is_nearer(&self, place: [f64; 2]) -> bool {
        let far = |away: [f64; 2]| {
            let middle = [0, 1].map(|axis| away[axis] + self.bed[axis] / 2.0);
            (place[0] - middle[0]).hypot(place[1] - middle[1])
        };
        far(self.away) < far([0.0; 2])
    }
}

impl Layout {
    pub(crate) fn plate_of(&self, build: usize) -> usize {
        self.plate_of.get(&build).copied().unwrap_or(0)
    }

    pub(crate) fn has_roles(&self) -> bool {
        let mut parts = self.parts.values().flatten();
        parts.any(|part| part.role.is_some())
    }

    /// The slicer shows its plates next to each other, and saves places that way. This is how far
    /// each is from the first, for telling whether something is on it.
    pub(crate) fn cell(&self, plate: usize) -> Option<Cell> {
        let bed = self.bed.filter(|_| plate < self.laid_out)?;
        let columns = (1..).find(|columns| columns * columns >= self.laid_out)?;
        let step = bed.map(|side| side * 1.2);
        // They're laid out by their numbers, whatever order the file has them in.
        let numbers = self.plates.iter().take(self.laid_out);
        let numbers = numbers.map(|plate| plate.id.parse().ok());
        let numbers: Option<Vec<usize>> = numbers
            .map(|number| number.filter(|number| (1..=self.laid_out).contains(number)))
            .collect();
        let place = numbers.map_or(plate, |numbers| numbers[plate] - 1);
        let away = [
            (place % columns) as f64 * step[0],
            (place / columns) as f64 * -step[1],
        ];
        Some(Cell { away, bed })
    }

    /// What the slicer says about one part of an object. What it says about the whole object
    /// applies too, except its name, which only fits an object without parts.
    ///
    /// `copy` counts how often the same part came before it in the object.
    pub(crate) fn part(&self, object: usize, part: usize, copy: usize, alone: bool) -> Part<'_> {
        let whole = self.objects.get(&object);
        let copies = self.parts.get(&(object, part));
        // If there's only one entry, it's about all of them.
        let own = copies.and_then(|copies| copies.get(copy).or(copies.last()));
        let own_name = own.and_then(|own| own.name.as_ref());
        let name = own_name.or(whole
            .and_then(|whole| whole.name.as_ref())
            .filter(|_| own.is_some() || alone));
        let extruder = own
            .and_then(|own| own.extruder.as_ref())
            .or(whole.and_then(|whole| whole.extruder.as_ref()));
        let number = extruder
            .and_then(Option::as_ref)
            .filter(|text| matches!(text.len(), 1 | 2) && !text.starts_with('0'));
        let number = number
            .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|text| text.parse::<usize>().ok());
        Part {
            name: name.map(Option::as_deref),
            filament: number.and_then(|number| self.filaments.get(number - 1).copied().flatten()),
            role: own.and_then(|own| own.role.clone()),
        }
    }
}

pub(crate) fn read(
    package: &mut Package<'_>,
    build: &[Build],
    filaments: &mut Vec<Filament>,
    findings: &mut Vec<Finding>,
) -> Result<Layout> {
    let mut layout = Layout {
        plates: vec![Plate::only(0)],
        ..Layout::default()
    };
    if package.contains(SETTINGS) {
        let text = package.read(SETTINGS, MAX_CONFIG)?;
        if first_visible(&text) == Some(b'{') {
            let settings = json::read(&text).ok_or(bad(DAMAGED))?;
            layout.settings = known_settings(&settings);
            if !layout.settings.is_empty() {
                let detail =
                    "Print settings in the file are shown for information. They aren't used.";
                findings.push(Finding::new(
                    "declarativeSettings",
                    Status::Transformed,
                    detail,
                ));
            }
            layout.filaments = read_filaments(&settings, filaments)?;
            layout.bed = bed(&settings);
        }
        let detail = "Printer settings and scripts in the file are never used or passed on.";
        findings.push(Finding::new(
            "machineAndExecutableSettings",
            Status::Unsupported,
            detail,
        ));
    }
    if package.contains(LAYOUT) {
        let text = package.read(LAYOUT, MAX_CONFIG)?;
        if first_visible(&text) != Some(b'<') || !read_layout(&text, build, &mut layout, findings)?
        {
            let detail = "The plate layout is in a form Studio doesn't know.";
            findings.push(Finding::new("vendorLayout", Status::Unsupported, detail));
        }
    }
    Ok(layout)
}

fn first_visible(text: &[u8]) -> Option<u8> {
    text.iter()
        .copied()
        .find(|byte| !matches!(byte, b' ' | b'\t'..=b'\r'))
}

/// Only plain numbers in a sensible range.
fn known_settings(settings: &Value) -> BTreeMap<&'static str, f64> {
    const KNOWN: [(&str, f64, f64); 6] = [
        ("layer_height", 0.01, 2.0),
        ("initial_layer_print_height", 0.01, 2.0),
        ("wall_loops", 0.0, 32.0),
        ("sparse_infill_density", 0.0, 100.0),
        ("enable_support", 0.0, 1.0),
        ("brim_width", 0.0, 50.0),
    ];
    let mut found = BTreeMap::new();
    for (name, min, max) in KNOWN {
        let value = match settings.get(name) {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) => match text.strip_suffix('%') {
                Some(text) if name == "sparse_infill_density" => short_number(text),
                Some(_) => None,
                None => short_number(text),
            },
            _ => None,
        };
        let counted = matches!(name, "wall_loops" | "enable_support");
        let usable =
            |value: &f64| (min..=max).contains(value) && (!counted || value.fract() == 0.0);
        if let Some(value) = value.filter(usable) {
            found.insert(name, value);
        }
    }
    found
}

/// The size of a rectangular bed that starts at zero, from corners such as `256x0`.
fn bed(settings: &Value) -> Option<[f64; 2]> {
    let corners = settings.get("printable_area")?.as_array()?;
    let corner = |corner: &Value| {
        let (x, y) = corner.as_str()?.split_once('x')?;
        Some([short_number(x)?, short_number(y)?])
    };
    let corners: Vec<_> = corners.iter().map(corner).collect::<Option<_>>()?;
    let bound = |pick: fn(f64, f64) -> f64| {
        let all = corners.iter().copied();
        all.reduce(|a, b| [pick(a[0], b[0]), pick(a[1], b[1])])
    };
    let (low, high) = (bound(f64::min)?, bound(f64::max)?);
    let usable = low == [0.0; 2] && high.iter().all(|side| (10.0..=5000.0).contains(side));
    usable.then_some(high)
}

/// Up to four digits, then optionally a point and up to five more.
fn short_number(text: &str) -> Option<f64> {
    let digits = |text: &str, most: usize| {
        (1..=most).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let plain = match text.split_once('.') {
        Some((whole, part)) => digits(whole, 4) && digits(part, 5),
        None => digits(text, 4),
    };
    plain.then(|| text.parse().ok()).flatten()
}

fn read_filaments(settings: &Value, filaments: &mut Vec<Filament>) -> Result<Vec<Option<usize>>> {
    let list = |name| settings.get(name).and_then(Value::as_array);
    let (Some(colours), Some(kinds)) = (list("filament_colour"), list("filament_type")) else {
        return Ok(Vec::new());
    };
    if colours.len() != kinds.len() || kinds.len() > MAX_NUMBERED {
        return Ok(Vec::new());
    }
    let mut numbered = Vec::new();
    for (value, kind) in colours.iter().zip(kinds) {
        // Keep the place of one that can't be read, so the others keep their numbers.
        let Ok([r, g, b, _]) = colour(value.as_str()) else {
            numbered.push(None);
            continue;
        };
        need(filaments.len() < MAX_FILAMENTS, "it has too many filaments")?;
        numbered.push(Some(filaments.len()));
        let material = material(&clean_name(kind.as_str(), "unknown"));
        filaments.push(Filament {
            material,
            name: None,
            colour: [r, g, b, 255],
        });
    }
    Ok(numbered)
}

type Entries<'a> = HashMap<Option<&'a str>, Option<&'a str>>;

/// `<metadata key="…" value="…"/>` entries. The same key twice is ambiguous.
fn entries<'a>(node: Node<'a, '_>) -> Result<Entries<'a>> {
    let mut found = HashMap::new();
    for item in named(node, "metadata") {
        need(
            found
                .insert(item.attribute("key"), item.attribute("value"))
                .is_none(),
            DAMAGED,
        )?;
    }
    Ok(found)
}

fn named<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    children(node).filter(move |child| is_named(*child, name))
}

fn is_named(node: Node<'_, '_>, name: &str) -> bool {
    node.tag_name().namespace().is_none() && node.tag_name().name() == name
}

fn details(node: Node<'_, '_>) -> Result<Details> {
    let entries = entries(node)?;
    let text = |key| {
        entries
            .get(&Some(key))
            .map(|value| value.map(str::to_owned))
    };
    Ok(Details {
        name: text("name"),
        extruder: text("extruder"),
        role: None,
    })
}

/// Returns `false` if this isn't a layout we know.
fn read_layout(
    text: &[u8],
    build: &[Build],
    layout: &mut Layout,
    findings: &mut Vec<Finding>,
) -> Result<bool> {
    let document = xml::parse(text)?;
    let root = document.root_element();
    if !is_named(root, "config") {
        return Ok(false);
    }
    for object in named(root, "object") {
        let id = whole(object.attribute("id"), 1, ID_LIMIT)?;
        need(
            layout.objects.insert(id, details(object)?).is_none(),
            DAMAGED,
        )?;
        for part in named(object, "part") {
            let part_id = whole(part.attribute("id"), 1, ID_LIMIT)?;
            let role = part.attribute("subtype");
            let role = role.filter(|role| *role != "normal_part");
            let details = Details {
                role: role.map(|role| clean_name(Some(role), "unknown")),
                ..details(part)?
            };
            layout.parts.entry((id, part_id)).or_default().push(details);
        }
    }

    // The slicer refers to "the second copy of object 4", so find which build item that is.
    let mut copies: HashMap<usize, Vec<usize>> = HashMap::new();
    for (position, item) in build.iter().enumerate() {
        copies.entry(item.object_id()).or_default().push(position);
    }
    let mut plates: Vec<Plate> = Vec::new();
    for plate in named(root, "plate") {
        let entries = entries(plate)?;
        let id = match entries.get(&Some("plater_id")) {
            Some(id) => whole(*id, 0, 10_000)?,
            None => plates.len() + 1,
        };
        let id = id.to_string();
        need(
            plates.len() < MAX_OBJECTS && plates.iter().all(|plate| plate.id != id),
            DAMAGED,
        )?;
        for copy in named(plate, "model_instance") {
            let copy = self::entries(copy)?;
            let object = whole(copy.get(&Some("object_id")).copied().flatten(), 1, ID_LIMIT)?;
            let number = match copy.get(&Some("instance_id")) {
                Some(number) => whole(*number, 0, MAX_OBJECTS)?,
                None => 0,
            };
            let position = copies
                .get(&object)
                .and_then(|copies| copies.get(number))
                .ok_or(bad(DAMAGED))?;
            need(
                layout.plate_of.insert(*position, plates.len()).is_none(),
                DAMAGED,
            )?;
        }
        let name = clean_name(
            entries.get(&Some("plater_name")).copied().flatten(),
            &format!("Plate {id}"),
        );
        plates.push(Plate {
            id,
            name: Some(name),
            objects: Vec::new(),
        });
    }
    if !plates.is_empty() {
        layout.laid_out = plates.len();
        if layout.plate_of.len() < build.len() {
            need(plates.len() < MAX_OBJECTS, DAMAGED)?;
            for position in 0..build.len() {
                layout.plate_of.entry(position).or_insert(plates.len());
            }
            plates.push(Plate {
                id: "unassigned".to_owned(),
                name: Some("Unassigned".to_owned()),
                objects: Vec::new(),
            });
        }
        layout.plates = plates;
        findings.push(Finding::new(
            "vendorPlates",
            Status::Transformed,
            "Plates from Bambu Studio or Orca Slicer were kept.",
        ));
    }
    let detail = "Part names and filament choices were kept. Other slicer settings stay in the original file.";
    findings.push(Finding::new(
        "vendorModelSettings",
        Status::Transformed,
        detail,
    ));
    Ok(true)
}
