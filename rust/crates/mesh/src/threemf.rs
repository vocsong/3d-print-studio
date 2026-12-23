//! Reads the shapes, parts, colours and filaments in a 3MF file.

use crate::{
    Assembly, Bounds, Colour, Filament, Finding, MAX_COORDINATE, MAX_MODEL_TRIANGLES, MAX_OBJECTS,
    MAX_PAINTED, MAX_TRIANGLES, Mesh, MeshError, Model, Notes, Object, Plate, Role, Source, Status,
    Step, Transform,
    bambu::{self, Layout},
    model::clean_name,
    package::{MAX_NOTES, Package, STUDIO_NOTES, bad, link, need},
    xml::{self, children, only, whole},
};
use roxmltree::Node;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

const CORE: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const PRODUCTION: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
const MATERIAL: &str = "http://schemas.microsoft.com/3dmanufacturing/material/2015/02";
const PAINTERS: [&str; 2] = [
    "http://schemas.bambulab.com/package/2021",
    "http://schemas.slic3r.org/3mf/2017/06",
];
const PAINT: [&str; 6] = [
    "paint_color",
    "paint_supports",
    "paint_seam",
    "custom_supports",
    "custom_seam",
    "mmu_segmentation",
];
pub(crate) const MAX_FILAMENTS: usize = 256;
const MAX_RESOURCES: usize = 1024;
const MAX_COMPONENTS: usize = 4096;
/// Bambu Studio gives each different part a file of its own.
const MAX_MODEL_FILES: usize = MAX_OBJECTS + 8;
const MAX_NESTING: usize = 24;
const ID_LIMIT: usize = i32::MAX as usize;

const DAMAGED: &str = "its description is damaged";
const MISSING: &str = "it refers to a part that isn't there";
const COLOURS: &str = "it has malformed colours or materials";
const TOO_MANY: &str = "it has too many parts or triangles";

type Result<T> = std::result::Result<T, MeshError>;

/// `#RRGGBB`, with opacity as an optional fourth pair.
pub(crate) fn colour(text: Option<&str>) -> Result<Colour> {
    let digits = text
        .and_then(|text| text.strip_prefix('#'))
        .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()));
    let digits = digits
        .filter(|digits| matches!(digits.len(), 6 | 8))
        .ok_or(bad(COLOURS))?;
    let pair = |at: usize| {
        digits
            .get(at..at + 2)
            .map_or(255, |pair| u8::from_str_radix(pair, 16).unwrap_or(255))
    };
    Ok([pair(0), pair(2), pair(4), pair(6)])
}

/// The first well-known plastic a name mentions, such as PLA in "Red PLA Basic".
pub(crate) fn material(name: &str) -> &'static str {
    const KNOWN: [&str; 10] = [
        "PLA", "PETG", "ABS", "ASA", "TPU", "PA", "PC", "PVA", "HIPS", "PP",
    ];
    let name = name.to_uppercase();
    let mut words = name.split(|c: char| !c.is_ascii_uppercase() && !c.is_ascii_digit());
    words
        .find_map(|word| KNOWN.into_iter().find(|known| *known == word))
        .unwrap_or("unknown")
}

fn transform(text: Option<&str>, unit: f64) -> Result<Transform> {
    let Some(text) = text else {
        return Ok(Transform::IDENTITY);
    };
    let mut values = [0.0; 12];
    let mut fields = text.split_whitespace();
    for value in &mut values {
        *value = xml::number(fields.next(), MAX_COORDINATE / unit.min(1.0))?;
    }
    need(fields.next().is_none(), DAMAGED)?;
    // Listed column by column. Only the last one is a distance.
    Transform::new(std::array::from_fn(|row| {
        [
            values[row],
            values[3 + row],
            values[6 + row],
            values[9 + row] * unit,
        ]
    }))
}

/// Something triangles can be given: a filament, colours, or a kind we don't show.
enum Material {
    Filaments(Vec<usize>),
    Colours(Vec<Colour>),
    Unsupported(usize),
}

/// What a triangle, or a whole object, was given.
#[derive(Clone, Copy, PartialEq, Default)]
struct Given {
    filament: Option<usize>,
    colours: Option<[Colour; 3]>,
}

fn given(
    materials: &HashMap<usize, Material>,
    group: Option<&str>,
    picks: [Option<&str>; 3],
) -> Result<Given> {
    if group.is_none() {
        need(picks == [None; 3], COLOURS)?;
        return Ok(Given::default());
    }
    let group = materials
        .get(&whole(group, 1, ID_LIMIT)?)
        .ok_or(bad(COLOURS))?;
    let count = match group {
        Material::Filaments(items) => items.len(),
        Material::Colours(items) => items.len(),
        Material::Unsupported(count) => *count,
    };
    let last = count.checked_sub(1).ok_or(bad(COLOURS))?;
    let first = whole(picks[0], 0, last)?;
    let mut corners = [first; 3];
    for (corner, pick) in corners.iter_mut().zip(picks).skip(1) {
        if pick.is_some() {
            *corner = whole(pick, 0, last)?;
        }
    }
    Ok(match group {
        Material::Filaments(items) => {
            need(
                corners == [first; 3],
                "it blends filaments within a triangle",
            )?;
            Given {
                filament: Some(items[first]),
                colours: None,
            }
        }
        Material::Colours(items) => Given {
            filament: None,
            colours: Some(corners.map(|corner| items[corner])),
        },
        Material::Unsupported(_) => Given::default(),
    })
}

struct Shape {
    mesh: Arc<Mesh>,
    given: Given,
    face_filaments: Arc<BTreeMap<u32, usize>>,
    corner_colours: Arc<BTreeMap<u32, [Colour; 3]>>,
    vendor_paint: Arc<BTreeMap<u32, BTreeMap<&'static str, String>>>,
}

impl Shape {
    fn painted(&self) -> usize {
        self.face_filaments.len() + self.corner_colours.len() + self.vendor_paint.len()
    }
}

/// Another object, possibly in another file of the package, placed inside this one.
struct Component {
    target: Target,
    transform: Transform,
}

type Target = (String, usize);

enum Content {
    Shape(Shape),
    Components(Vec<Component>),
}

struct Resource {
    id: usize,
    name: String,
    role: Role,
    content: Content,
}

pub(crate) struct Build {
    target: Target,
    transform: Transform,
    printable: bool,
}

impl Build {
    pub(crate) fn object_id(&self) -> usize {
        self.target.1
    }
}

#[derive(Default)]
struct Reader {
    /// By file, in the order each file lists them.
    files: BTreeMap<String, Vec<Resource>>,
    build: Vec<Build>,
    filaments: Vec<Filament>,
    source_unit: String,
    unsupported: BTreeSet<String>,
    painted: usize,
    triangles: usize,
    components: usize,
}

impl Reader {
    fn unsupported(&mut self, feature: impl Into<String>) {
        self.unsupported.insert(feature.into());
    }

    fn count_painted(&mut self) -> Result<()> {
        self.painted += 1;
        need(
            self.painted <= MAX_PAINTED,
            "it has too many painted triangles",
        )
    }

    fn read_all(&mut self, package: &mut Package<'_>, main: &str) -> Result<()> {
        let mut waiting = vec![main.to_owned()];
        while let Some(file) = waiting.pop() {
            if self.files.contains_key(&file) {
                continue;
            }
            need(
                self.files.len() < MAX_MODEL_FILES && file.ends_with(".model"),
                MISSING,
            )?;
            let resources = self.read_file(package, &file, file == main)?;
            for resource in &resources {
                if let Content::Components(components) = &resource.content {
                    waiting.extend(
                        components
                            .iter()
                            .map(|component| component.target.0.clone()),
                    );
                }
            }
            if file == main {
                waiting.extend(self.build.iter().map(|build| build.target.0.clone()));
            }
            self.files.insert(file, resources);
        }
        self.check_nesting()
    }

    fn read_file(
        &mut self,
        package: &mut Package<'_>,
        file: &str,
        main: bool,
    ) -> Result<Vec<Resource>> {
        let bytes = package.read_model(file)?;
        let document = xml::parse(&bytes)?;
        let root = document.root_element();
        need(root.has_tag_name((CORE, "model")), "it isn't a 3MF model")?;
        for prefix in root
            .attribute("requiredextensions")
            .unwrap_or_default()
            .split_whitespace()
        {
            let known = root
                .lookup_namespace_uri(Some(prefix))
                .is_some_and(|uri| [MATERIAL, PRODUCTION].contains(&uri));
            need(known, "it needs a 3MF extension")?;
        }
        let unit_name = root.attribute("unit").unwrap_or("millimeter");
        let unit = match unit_name {
            "micron" | "um" => 0.001,
            "millimeter" | "mm" => 1.0,
            "centimeter" | "cm" => 10.0,
            "meter" | "m" => 1000.0,
            "inch" | "in" => 25.4,
            "foot" | "ft" => 304.8,
            _ => return Err(bad("it uses an unknown unit")),
        };
        if main {
            self.source_unit = unit_name.to_owned();
        }
        if children(root).any(|child| child.has_tag_name((CORE, "metadata"))) {
            self.unsupported("modelMetadata");
        }
        let resources = only(root, (CORE, "resources")).ok_or(bad(DAMAGED))?;
        need(children(resources).count() <= MAX_RESOURCES, TOO_MANY)?;
        let materials = self.read_materials(package, resources)?;
        let mut objects = Vec::new();
        for item in children(resources).filter(|item| item.has_tag_name((CORE, "object"))) {
            objects.push(self.read_object(item, file, unit, &materials)?);
        }

        let builds = children(root)
            .filter(|child| child.has_tag_name((CORE, "build")))
            .count();
        need(builds <= 1, DAMAGED)?;
        if main {
            let build = only(root, (CORE, "build")).ok_or(bad("it has nothing to print"))?;
            for item in children(build) {
                need(item.has_tag_name((CORE, "item")), DAMAGED)?;
                need(self.build.len() < MAX_OBJECTS, TOO_MANY)?;
                let printable = match item.attribute("printable") {
                    None | Some("true" | "1") => true,
                    Some("false" | "0") => false,
                    Some(_) => return Err(bad(DAMAGED)),
                };
                let (target, transform) = placed(item, file, unit)?;
                self.build.push(Build {
                    target,
                    transform,
                    printable,
                });
            }
            need(!self.build.is_empty(), "it has nothing to print")?;
        }
        Ok(objects)
    }

    fn read_materials(
        &mut self,
        package: &Package<'_>,
        resources: Node<'_, '_>,
    ) -> Result<HashMap<usize, Material>> {
        let (mut ids, mut materials, mut images) = (HashSet::new(), HashMap::new(), HashSet::new());
        for item in children(resources) {
            let id = whole(item.attribute("id"), 1, ID_LIMIT)?;
            need(ids.insert(id), "it uses the same number for two things")?;
            let count = children(item).count();
            if item.has_tag_name((CORE, "object")) {
                continue;
            }
            let material = if item.has_tag_name((CORE, "basematerials")) {
                need((1..=MAX_FILAMENTS).contains(&count), COLOURS)?;
                let mut filaments = Vec::new();
                for base in children(item) {
                    need(
                        base.has_tag_name((CORE, "base")) && self.filaments.len() < MAX_FILAMENTS,
                        COLOURS,
                    )?;
                    let name = clean_name(base.attribute("name"), "Material");
                    let colour = colour(base.attribute("displaycolor"))?;
                    filaments.push(self.filaments.len());
                    self.filaments.push(Filament {
                        material: self::material(&name),
                        name: Some(name),
                        colour,
                    });
                }
                Material::Filaments(filaments)
            } else if item.has_tag_name((MATERIAL, "colorgroup")) {
                need((1..=MAX_PAINTED).contains(&count), COLOURS)?;
                let read = |entry: Node<'_, '_>| {
                    need(entry.has_tag_name((MATERIAL, "color")), COLOURS)?;
                    colour(entry.attribute("color"))
                };
                Material::Colours(children(item).map(read).collect::<Result<_>>()?)
            } else {
                self.unsupported(format!(
                    "resource:{}",
                    clean_name(Some(item.tag_name().name()), "extension")
                ));
                if item.has_tag_name((MATERIAL, "texture2d")) {
                    need(package.contains(link(item.attribute("path"))?), MISSING)?;
                    images.insert(id);
                }
                Material::Unsupported(count)
            };
            materials.insert(id, material);
        }
        for item in children(resources) {
            if item.has_tag_name((MATERIAL, "texture2dgroup")) {
                need(
                    images.contains(&whole(item.attribute("texid"), 1, ID_LIMIT)?),
                    MISSING,
                )?;
            } else if item.has_tag_name((MATERIAL, "multiproperties")) {
                for group in item
                    .attribute("pids")
                    .unwrap_or_default()
                    .split_whitespace()
                {
                    need(
                        materials.contains_key(&whole(Some(group), 1, ID_LIMIT)?),
                        MISSING,
                    )?;
                }
            }
        }
        Ok(materials)
    }

    fn read_object(
        &mut self,
        item: Node<'_, '_>,
        file: &str,
        unit: f64,
        materials: &HashMap<usize, Material>,
    ) -> Result<Resource> {
        let id = whole(item.attribute("id"), 1, ID_LIMIT)?;
        let name = clean_name(item.attribute("name"), &format!("Object {id}"));
        let role = match item.attribute("type") {
            None | Some("model") => Role::Model,
            Some("support") => Role::Support,
            Some("solidsupport") => Role::SolidSupport,
            Some("surface") => Role::Surface,
            Some("other") => Role::Other,
            Some(_) => return Err(bad("it has an object of an unknown kind")),
        };
        let parts = |name| children(item).filter(move |child| child.has_tag_name((CORE, name)));
        need(
            parts("mesh").count() + parts("components").count() == 1,
            DAMAGED,
        )?;
        let whole_object = given(
            materials,
            item.attribute("pid"),
            [item.attribute("pindex"), None, None],
        )?;
        let content = if let Some(mesh) = only(item, (CORE, "mesh")) {
            Content::Shape(self.read_shape(item, mesh, unit, materials, whole_object)?)
        } else {
            need(whole_object == Given::default(), COLOURS)?;
            let mut components = Vec::new();
            for child in parts("components").flat_map(children) {
                need(
                    child.has_tag_name((CORE, "component")) && self.components < MAX_COMPONENTS,
                    TOO_MANY,
                )?;
                self.components += 1;
                let (target, transform) = placed(child, file, unit)?;
                components.push(Component { target, transform });
            }
            need(!components.is_empty(), "it has an empty group")?;
            Content::Components(components)
        };
        Ok(Resource {
            id,
            name,
            role,
            content,
        })
    }

    fn read_shape(
        &mut self,
        item: Node<'_, '_>,
        mesh: Node<'_, '_>,
        unit: f64,
        materials: &HashMap<usize, Material>,
        whole_object: Given,
    ) -> Result<Shape> {
        let list = |name| only(mesh, (CORE, name)).ok_or(bad(DAMAGED));
        let (corners, faces) = (list("vertices")?, list("triangles")?);
        let (corner_count, face_count) = (children(corners).count(), children(faces).count());
        need(
            (3..=MAX_TRIANGLES * 3).contains(&corner_count)
                && (1..=MAX_TRIANGLES).contains(&face_count),
            TOO_MANY,
        )?;
        self.triangles += face_count;
        need(self.triangles <= MAX_MODEL_TRIANGLES, TOO_MANY)?;

        let mut vertices = Vec::with_capacity(corner_count);
        for corner in children(corners) {
            need(corner.has_tag_name((CORE, "vertex")), DAMAGED)?;
            let mut place = [0.0; 3];
            for (value, axis) in place.iter_mut().zip(["x", "y", "z"]) {
                *value = xml::number(corner.attribute(axis), MAX_COORDINATE / unit)? * unit;
            }
            vertices.push(place);
        }
        let mut triangles = Vec::with_capacity(face_count);
        let (mut face_filaments, mut corner_colours, mut vendor_paint) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for (face, number) in children(faces).zip(0..) {
            need(face.has_tag_name((CORE, "triangle")), DAMAGED)?;
            let mut triangle = [0; 3];
            for (value, name) in triangle.iter_mut().zip(["v1", "v2", "v3"]) {
                *value = whole(face.attribute(name), 0, corner_count - 1)? as u32;
            }
            triangles.push(triangle);

            let picks = ["p1", "p2", "p3"].map(|name| face.attribute(name));
            let own_group = face.attribute("pid");
            if own_group.is_some() || picks != [None; 3] {
                // Without a group of its own, a triangle uses the object's.
                let usual = item.attribute("pindex").filter(|_| own_group.is_none());
                let group = own_group.or(item.attribute("pid"));
                let own = given(materials, group, [picks[0].or(usual), picks[1], picks[2]])?;
                if let Some(filament) = own
                    .filament
                    .filter(|_| own.filament != whole_object.filament)
                {
                    self.count_painted()?;
                    face_filaments.insert(number, filament);
                }
                if let Some(colours) = own.colours.filter(|_| own.colours != whole_object.colours) {
                    self.count_painted()?;
                    corner_colours.insert(number, colours);
                }
            }
            let paint = self.read_paint(face);
            if !paint.is_empty() {
                self.count_painted()?;
                vendor_paint.insert(number, paint);
            }
        }
        Ok(Shape {
            mesh: Arc::new(Mesh::new(&vertices, &triangles)?),
            given: whole_object,
            face_filaments: Arc::new(face_filaments),
            corner_colours: Arc::new(corner_colours),
            vendor_paint: Arc::new(vendor_paint),
        })
    }

    /// Another slicer's painting. It's kept as written, if it looks right.
    fn read_paint(&mut self, face: Node<'_, '_>) -> BTreeMap<&'static str, String> {
        let mut kept = BTreeMap::new();
        for attribute in face.attributes() {
            let (space, name, value) = (attribute.namespace(), attribute.name(), attribute.value());
            if space.is_none() && matches!(name, "v1" | "v2" | "v3" | "pid" | "p1" | "p2" | "p3") {
                continue;
            }
            let paint = PAINT.into_iter().find(|paint| *paint == name);
            let Some(paint) = paint.filter(|_| space.is_none_or(|space| PAINTERS.contains(&space)))
            else {
                self.unsupported("triangleExtensions");
                continue;
            };
            let plain = (1..=256).contains(&value.len())
                && value.bytes().all(|byte| byte.is_ascii_hexdigit());
            if plain && !kept.contains_key(paint) {
                kept.insert(paint, value.to_owned());
            } else {
                self.unsupported("unrecognizedVendorPaint");
            }
        }
        kept
    }

    fn find(&self, (file, id): &Target) -> Result<&Resource> {
        let found = self
            .files
            .get(file)
            .and_then(|resources| resources.iter().find(|resource| resource.id == *id));
        found.ok_or(bad(MISSING))
    }

    /// Refuses groups that contain themselves, or are nested too deeply.
    fn check_nesting(&self) -> Result<()> {
        let mut heights = HashMap::new();
        for (file, resources) in &self.files {
            for resource in resources {
                self.height(&(file.clone(), resource.id), 0, &mut heights)?;
            }
        }
        self.build
            .iter()
            .try_for_each(|build| self.find(&build.target).map(drop))
    }

    /// How many levels are below an object. A loop never ends, so it runs into the limit too.
    fn height(
        &self,
        target: &Target,
        depth: usize,
        heights: &mut HashMap<Target, usize>,
    ) -> Result<usize> {
        const TOO_DEEP: &str = "its groups are nested too deeply";
        need(depth <= MAX_NESTING, TOO_DEEP)?;
        if let Some(height) = heights.get(target) {
            return Ok(*height);
        }
        let mut height = 0;
        if let Content::Components(components) = &self.find(target)?.content {
            for component in components {
                height = height.max(1 + self.height(&component.target, depth + 1, heights)?);
            }
        }
        need(height <= MAX_NESTING, TOO_DEEP)?;
        heights.insert(target.clone(), height);
        Ok(height)
    }

    /// Every shape to print, once for each place it's used.
    fn place_all(&self, layout: &Layout) -> Result<Vec<(usize, Object)>> {
        let (mut objects, mut triangles, mut painted) = (Vec::new(), 0, 0);
        for (number, build) in self.build.iter().enumerate() {
            let root = self.find(&build.target)?;
            let mut copies: HashMap<usize, usize> = HashMap::new();
            let mut waiting = vec![(root, build.transform, Vec::new())];
            while let Some((resource, transform, path)) = waiting.pop() {
                let shape = match &resource.content {
                    Content::Shape(shape) => shape,
                    Content::Components(components) => {
                        for (index, component) in components.iter().enumerate().rev() {
                            let inner = self.find(&component.target)?;
                            let mut path: Vec<Step> = path.clone();
                            path.push(Step {
                                index,
                                name: inner.name.clone(),
                                transform: component.transform,
                            });
                            waiting.push((inner, transform.after(&component.transform)?, path));
                        }
                        continue;
                    }
                };
                triangles += shape.mesh.triangles().len();
                painted += shape.painted();
                need(
                    objects.len() < MAX_OBJECTS
                        && triangles <= MAX_MODEL_TRIANGLES
                        && painted <= MAX_PAINTED,
                    TOO_MANY,
                )?;
                shape.mesh.placed_bounds(&transform)?;

                let copy = copies.entry(resource.id).or_default();
                let own = layout.part(root.id, resource.id, *copy, path.is_empty());
                *copy += 1;
                let assembly = Assembly {
                    build: number,
                    root_id: root.id,
                    root_name: root.name.clone(),
                    root_transform: build.transform,
                    path,
                };
                objects.push((
                    number,
                    Object {
                        name: own.name.map_or_else(
                            || resource.name.clone(),
                            |name| clean_name(name, &resource.name),
                        ),
                        role: resource.role,
                        // A part with an unknown purpose, such as a cut-out, must never print as solid.
                        printable: build.printable && own.role.is_none(),
                        filament: own.filament.or(shape.given.filament),
                        face_filaments: shape.face_filaments.clone(),
                        colour: shape.given.colours.map(|colours| colours[0]),
                        corner_colours: Some(shape.corner_colours.clone())
                            .filter(|colours| !colours.is_empty()),
                        vendor_paint: shape.vendor_paint.clone(),
                        vendor_role: own.role,
                        ..Object::new(shape.mesh.clone(), transform, Source::ThreeMf(assembly))
                    },
                ));
            }
        }
        Ok(objects)
    }
}

/// What a `component` or build `item` points to, and where it goes.
fn placed(item: Node<'_, '_>, file: &str, unit: f64) -> Result<(Target, Transform)> {
    let file = match item.attribute((PRODUCTION, "path")) {
        None => file,
        path => link(path)?,
    };
    let id = whole(item.attribute("objectid"), 1, ID_LIMIT)?;
    Ok((
        (file.to_owned(), id),
        transform(item.attribute("transform"), unit)?,
    ))
}

impl Model {
    pub fn from_3mf(bytes: &[u8]) -> Result<Self> {
        let mut package = Package::open(bytes)?;
        let (main, guessed) = package.find_model()?;
        let mut reader = Reader::default();
        reader.read_all(&mut package, &main)?;

        let mut findings = Vec::new();
        if guessed {
            let detail = "The file doesn't say where its model is, so the usual place was used.";
            findings.push(Finding::new(
                "packageRelationship",
                Status::Transformed,
                detail,
            ));
        }
        let layout = bambu::read(
            &mut package,
            &reader.build,
            &mut reader.filaments,
            &mut findings,
        )?;
        let placed = reader.place_all(&layout)?;

        let mut plates = layout.plates.clone();
        for (position, (build, _)) in placed.iter().enumerate() {
            plates[layout.plate_of(*build)].objects.push(position);
        }
        let mut objects: Vec<_> = placed.into_iter().map(|(_, object)| object).collect();
        put_on_their_plates(&mut objects, &plates, &layout)?;
        let notes = if package.contains(STUDIO_NOTES) {
            Some(Notes {
                json: package.read(STUDIO_NOTES, MAX_NOTES)?,
                model: fingerprint(&package.read_model(&main)?),
            })
        } else {
            None
        };
        let unread_parts = package.unused();
        findings.extend(self::findings(&reader, &layout, &objects, &unread_parts));
        Ok(Self {
            objects,
            plates,
            filaments: reader.filaments,
            settings: layout.settings,
            source_unit: reader.source_unit,
            findings,
            unread_parts,
            notes,
        })
    }
}

/// Takes off what the slicer added to show its plates next to each other, so everything is where
/// it is on its own plate.
fn put_on_their_plates(objects: &mut [Object], plates: &[Plate], layout: &Layout) -> Result<()> {
    // Other programs that write such files may not lay plates out like this. A part here or there
    // can be parked beside its plate, so all of them together decide.
    let (mut laid_out, mut on_top) = (0, 0);
    let mut moves = Vec::new();
    for (number, plate) in plates.iter().enumerate() {
        let cell = layout.cell(number);
        let Some(cell) = cell.filter(|cell| cell.away != [0.0; 2]) else {
            continue;
        };
        for position in &plate.objects {
            let object = &objects[*position];
            let Bounds { min, max } = object.mesh.placed_bounds(&object.transform)?;
            let middle = [0, 1].map(|axis| f64::midpoint(min[axis], max[axis]));
            if cell.is_nearer(middle) {
                laid_out += 1;
            } else {
                on_top += 1;
            }
        }
        moves.push((plate, cell.away));
    }
    if laid_out <= on_top {
        return Ok(());
    }
    for (plate, [x, y]) in moves {
        let back = [
            [1.0, 0.0, 0.0, -x],
            [0.0, 1.0, 0.0, -y],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let back = Transform::new(back)?;
        for position in &plate.objects {
            let object = &mut objects[*position];
            object.transform = back.after(&object.transform)?;
        }
    }
    Ok(())
}

/// The SHA-256 of some bytes, as text.
pub fn fingerprint(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn findings(
    reader: &Reader,
    layout: &Layout,
    objects: &[Object],
    unread: &[String],
) -> Vec<Finding> {
    use Status::{Retained, Transformed, Unsupported};
    let mut found = Vec::new();
    if layout.has_roles() {
        let detail =
            "Parts such as cut-outs and support blockers are kept, but never printed as solid.";
        found.push(Finding::new("vendorModifiers", Unsupported, detail));
    }
    if objects.iter().any(|object| !object.vendor_paint.is_empty()) {
        let detail = "Painting from another slicer is kept, but Studio can't show or use it.";
        found.push(Finding::new("vendorTrianglePaint", Retained, detail));
    }
    for feature in reader.unsupported.iter().take(32) {
        let detail = "Studio doesn't use this. The original file keeps it.";
        found.push(Finding::new(feature.clone(), Unsupported, detail));
    }
    if !unread.is_empty() {
        let detail = "Some files inside weren't read. The original keeps them.";
        found.push(Finding::new("additionalParts", Unsupported, detail));
    }
    let detail = "Parts keep their grouping, and are measured in millimetres.";
    found.push(Finding::new(
        "geometryComponentsAndTransforms",
        Transformed,
        detail,
    ));
    if !reader.filaments.is_empty() {
        let detail = "The file's materials are listed as filaments. You choose the real spools.";
        found.push(Finding::new("logicalMaterials", Transformed, detail));
    }
    found
}
