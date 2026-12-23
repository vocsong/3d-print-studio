//! 3MF files. Other programs can open them, and Studio gets back everything it knew.

use crate::zip;
use std::{
    collections::{HashMap, HashSet},
    fmt::{Display, LowerExp, Write as _},
    sync::Arc,
};
use studio_mesh::{
    Colour, MAX_NOTES, MAX_PART, Mesh, Model, STUDIO_NOTES, Transform, clean_name, fingerprint,
};
use studio_scene::{Filament, FileNotes, Object, Plate, Scene, moved_to_plate, plate_place};
use studio_worker::Failure;

const MODEL: &str = "3D/3dmodel.model";
const TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/><Default Extension="json" ContentType="application/json"/></Types>"#;
const LINKS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#;
const START: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:m="http://schemas.microsoft.com/3dmanufacturing/material/2015/02"><metadata name="Application">Vocs 3D Studio "#,
    env!("CARGO_PKG_VERSION"),
    "</metadata><resources>"
);
/// The numbers of the lists of filaments and colours. Objects come after them.
const FILAMENTS: usize = 1;
const COLOURS: usize = 2;
/// What a part without a colour looks like here.
const PLAIN: Colour = [0xC9, 0xCD, 0xD6, 0xFF];
/// Readers, Studio too, don't take more in one list.
const MAX_COLOURS: usize = 30_000;

/// Finds the shape in a file.
pub type FindMesh<'a, F> = &'a mut dyn FnMut(&F) -> Result<Arc<Mesh>, Failure>;

/// Writes one plate, or all of them.
pub fn write<F: Clone>(
    scene: &Scene<F>,
    plate: Option<&str>,
    mesh: FindMesh<'_, F>,
) -> Result<Vec<u8>, Failure> {
    let plates = chosen(scene, plate)?;
    let items = items(scene, &plates);
    if items.is_empty() {
        return Err(Failure::refused("There's nothing on it to export."));
    }
    let filaments = filaments(scene, plate.is_some(), &items);
    let objects: Vec<_> = items
        .iter()
        .flat_map(|item| &item.objects)
        .copied()
        .collect();
    let mut model = ModelText::new(&filaments, has_many_colours(&objects));
    for item in &items {
        model.add(item, mesh)?;
    }
    let text = model.finish();
    if text.len() > MAX_PART {
        return Err(Failure::refused(
            "This is too much for one 3MF file. Export one plate at a time, or simplify its parts.",
        ));
    }

    let notes = FileNotes {
        model: fingerprint(text.as_bytes()),
        scene: noted(scene, &plates, &items, &filaments),
    };
    let notes = serde_json::to_vec(&notes)?;
    if notes.len() > MAX_NOTES {
        return Err(Failure::refused(
            "There's too much paint for one 3MF file. Export one plate at a time.",
        ));
    }
    let file = zip::pack(&[
        ("[Content_Types].xml", TYPES.as_bytes()),
        ("_rels/.rels", LINKS.as_bytes()),
        (MODEL, text.as_bytes()),
        (STUDIO_NOTES, &notes),
    ]);
    check(&file, &items, mesh)?;
    Ok(file)
}

fn chosen<'a, F>(scene: &'a Scene<F>, plate: Option<&str>) -> Result<Vec<&'a Plate>, Failure> {
    let Some(id) = plate else {
        return Ok(scene.plates.iter().collect());
    };
    let found = scene.plates.iter().find(|plate| plate.id == id);
    Ok(vec![found.ok_or_else(|| {
        Failure::refused("That plate isn't in the project.")
    })?])
}

/// What other programs treat as one thing: a part, or the parts of one group.
struct Item<'a, F> {
    objects: Vec<&'a Object<F>>,
    /// How far its plate is from the first one.
    away: [f64; 2],
}

impl<F> Item<'_, F> {
    /// Where everything on its plate goes.
    fn place(&self) -> Result<Transform, Failure> {
        Transform::new(moved_to_plate(self.away)).map_err(Failure::refused)
    }
}

fn items<'a, F>(scene: &'a Scene<F>, plates: &[&Plate]) -> Vec<Item<'a, F>> {
    let mut items: Vec<Item<'a, F>> = Vec::new();
    for (number, plate) in plates.iter().enumerate() {
        let away = plate_place(number, plates.len());
        let start = items.len();
        for id in &plate.objects {
            let Some(object) = scene.objects.iter().find(|object| object.id == *id) else {
                continue;
            };
            // Whether it prints is up to the whole item, so parts that differ in that stay apart.
            let together = items[start..].iter_mut().find(|item| {
                let other = item.objects[0];
                object.group.is_some()
                    && object.group == other.group
                    && object.printable == other.printable
            });
            match together {
                Some(item) => item.objects.push(object),
                None => items.push(Item {
                    objects: vec![object],
                    away,
                }),
            }
        }
    }
    items
}

/// All of them with a whole project. With one plate, only what it uses.
fn filaments<'a, F>(
    scene: &'a Scene<F>,
    one_plate: bool,
    items: &[Item<'_, F>],
) -> Vec<&'a Filament> {
    let used = |filament: &&Filament| {
        let mut objects = items.iter().flat_map(|item| &item.objects);
        !one_plate
            || objects.any(|object| {
                object.filament == Some(filament.id)
                    || object.face_filaments.values().any(|id| *id == filament.id)
            })
    };
    scene.filaments.iter().filter(used).collect()
}

/// What only Studio can read. Exact shapes, pictures and the files things came from stay behind.
fn noted<F: Clone>(
    scene: &Scene<F>,
    plates: &[&Plate],
    items: &[Item<'_, F>],
    filaments: &[&Filament],
) -> Scene<usize> {
    let written = items.iter().flat_map(|item| &item.objects);
    let positions: HashMap<_, _> = written.zip(0..).map(|(object, n)| (object.id, n)).collect();
    let objects = scene.objects.iter();
    let objects = objects.filter(|object| positions.contains_key(&object.id));
    let objects: Vec<_> = objects
        .map(|object| Object {
            solid: None,
            texture: None,
            import: None,
            source: None,
            ..object.clone()
        })
        .collect();
    let mut places: Vec<_> = objects.iter().map(|object| positions[&object.id]).collect();
    places.reverse();
    let scene = Scene {
        format: scene.format,
        objects,
        plates: plates.iter().copied().cloned().collect(),
        filaments: filaments.iter().copied().cloned().collect(),
        imports: Vec::new(),
    };
    // Shapes are all that's left, one for each object and in their order.
    let numbered = scene.map_files(|_, _| places.pop().ok_or(()));
    numbered.unwrap_or_else(|()| unreachable!("every object has one shape"))
}

/// The shortest text that gives back exactly this number.
fn short(number: impl Display + LowerExp) -> String {
    let plain = number.to_string();
    if plain.len() <= 24 {
        plain
    } else {
        format!("{number:e}")
    }
}

/// Column by column, without the row that's always the same.
fn matrix(transform: &Transform) -> String {
    let rows = transform.rows();
    let numbers = (0..4).flat_map(|column| (0..3).map(move |row| short(rows[row][column])));
    numbers.collect::<Vec<_>>().join(" ")
}

fn hex([red, green, blue, opacity]: Colour) -> String {
    format!("#{red:02X}{green:02X}{blue:02X}{opacity:02X}")
}

/// Text that can go between quotes.
fn quoted(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            _ => safe.push(letter),
        }
    }
    safe
}

fn name<F>(object: &Object<F>) -> String {
    quoted(&clean_name(Some(&object.name), "Part"))
}

/// Whether these have more different colours than there can be in one file.
pub(crate) fn has_many_colours<F>(objects: &[&Object<F>]) -> bool {
    // Colours only count where there's no filament.
    let shown = objects.iter().filter(|object| object.filament.is_none());
    let colours = shown.flat_map(|object| {
        let corners = object.corner_colours.values().flatten().copied();
        corners.chain(object.colour).chain([PLAIN])
    });
    colours.collect::<HashSet<_>>().len() > MAX_COLOURS
}

/// The model file while it's being written.
struct ModelText<'a, F> {
    /// There are too many colours, so the ones that are nearly the same become one.
    coarse: bool,
    filaments: String,
    /// Where each filament is in the list.
    places: HashMap<u32, usize>,
    colours: String,
    colour_places: HashMap<Colour, usize>,
    objects: String,
    build: String,
    last_id: usize,
    /// Objects that are in it already. Copies share one.
    written: Vec<(usize, Arc<Mesh>, &'a Object<F>)>,
}

impl<'a, F> ModelText<'a, F> {
    fn new(filaments: &[&Filament], coarse: bool) -> Self {
        let mut list = String::new();
        for filament in filaments {
            let name = match &filament.name {
                Some(name) => format!("{name} ({})", filament.material),
                None => filament.material.clone(),
            };
            let (name, colour) = (
                quoted(&clean_name(Some(&name), "Filament")),
                hex(filament.colour),
            );
            let _ = write!(list, r#"<base name="{name}" displaycolor="{colour}"/>"#);
        }
        Self {
            coarse,
            filaments: list,
            places: filaments.iter().zip(0..).map(|(f, n)| (f.id, n)).collect(),
            colours: String::new(),
            colour_places: HashMap::new(),
            objects: String::new(),
            build: String::new(),
            last_id: FILAMENTS.max(COLOURS),
            written: Vec::new(),
        }
    }

    fn colour(&mut self, colour: Colour) -> usize {
        let colour = if self.coarse {
            // Eyes tell the least difference in blue. This leaves 16,384 colours at most.
            let [red, green, blue, _] = colour;
            [
                red & 0xF8 | red >> 5,
                green & 0xF8 | green >> 5,
                blue & 0xF0 | blue >> 4,
                0xFF,
            ]
        } else {
            colour
        };
        let next = self.colour_places.len();
        *self.colour_places.entry(colour).or_insert_with(|| {
            let _ = write!(self.colours, r#"<m:color color="{}"/>"#, hex(colour));
            next
        })
    }

    fn next_id(&mut self) -> usize {
        self.last_id += 1;
        self.last_id
    }

    fn add(&mut self, item: &Item<'a, F>, mesh: FindMesh<'_, F>) -> Result<(), Failure> {
        let mut parts = Vec::new();
        for object in &item.objects {
            parts.push((self.object(object, &mesh(&object.mesh)?), object));
        }
        let away = item.place()?;
        let (id, place) = if let [(id, object)] = parts[..] {
            (id, away.after(&object.transform).map_err(Failure::refused)?)
        } else {
            let id = self.next_id();
            let name = name(item.objects[0]);
            let _ = write!(
                self.objects,
                r#"<object id="{id}" name="{name}" type="model"><components>"#
            );
            for (part, object) in &parts {
                let place = matrix(&object.transform);
                let _ = write!(
                    self.objects,
                    r#"<component objectid="{part}" transform="{place}"/>"#
                );
            }
            self.objects.push_str("</components></object>");
            (id, away)
        };
        let prints = if item.objects[0].printable {
            ""
        } else {
            r#" printable="0""#
        };
        let place = matrix(&place);
        let _ = write!(
            self.build,
            r#"<item objectid="{id}" transform="{place}"{prints}/>"#
        );
        Ok(())
    }

    /// Writes an object without its place, unless there's one just like it. Returns its number.
    fn object(&mut self, object: &'a Object<F>, mesh: &Arc<Mesh>) -> usize {
        let same = |(_, shape, other): &&(usize, Arc<Mesh>, &Object<F>)| {
            Arc::ptr_eq(shape, mesh)
                && other.name == object.name
                && other.filament == object.filament
                && other.colour == object.colour
                && other.face_filaments == object.face_filaments
                && other.corner_colours == object.corner_colours
        };
        if let Some((id, ..)) = self.written.iter().find(same) {
            return *id;
        }
        let id = self.next_id();
        self.written.push((id, mesh.clone(), object));
        // Colours are only for show, and a filament wins over them.
        let colours = (object.filament.is_none()).then_some(&object.corner_colours);
        let painted = !object.face_filaments.is_empty() || colours.is_some_and(|c| !c.is_empty());
        let looks = if let Some(filament) = object.filament {
            format!(r#" pid="{FILAMENTS}" pindex="{}""#, self.places[&filament])
        } else if painted || object.colour.is_some() {
            // Where some triangles have a colour, the others need one too.
            let colour = self.colour(object.colour.unwrap_or(PLAIN));
            format!(r#" pid="{COLOURS}" pindex="{colour}""#)
        } else {
            String::new()
        };
        let name = name(object);
        // The standard has other types too, such as supports. But Bambu Studio 2.9.1 refuses a file
        // with one of those, so what a part is for is only in the notes.
        let _ = write!(
            self.objects,
            r#"<object id="{id}" name="{name}" type="model"{looks}><mesh><vertices>"#
        );
        for vertex in mesh.vertices() {
            let [x, y, z] = vertex.map(short);
            let _ = write!(self.objects, r#"<vertex x="{x}" y="{y}" z="{z}"/>"#);
        }
        self.objects.push_str("</vertices><triangles>");
        for (number, [a, b, c]) in (0..).zip(mesh.triangles()) {
            let paint = if let Some(filament) = object.face_filaments.get(&number) {
                format!(r#" pid="{FILAMENTS}" p1="{}""#, self.places[filament])
            } else if let Some(colours) = colours.and_then(|colours| colours.get(&number)) {
                let [a, b, c] = colours.map(|colour| self.colour(colour));
                format!(r#" pid="{COLOURS}" p1="{a}" p2="{b}" p3="{c}""#)
            } else {
                String::new()
            };
            let _ = write!(
                self.objects,
                r#"<triangle v1="{a}" v2="{b}" v3="{c}"{paint}/>"#
            );
        }
        self.objects.push_str("</triangles></mesh></object>");
        id
    }

    fn finish(self) -> String {
        let mut text = START.to_owned();
        if !self.filaments.is_empty() {
            let _ = write!(
                text,
                r#"<basematerials id="{FILAMENTS}">{}</basematerials>"#,
                self.filaments
            );
        }
        if !self.colours.is_empty() {
            let _ = write!(
                text,
                r#"<m:colorgroup id="{COLOURS}">{}</m:colorgroup>"#,
                self.colours
            );
        }
        text.push_str(&self.objects);
        text.push_str("</resources><build>");
        text.push_str(&self.build);
        text.push_str("</build></model>");
        text
    }
}

/// Reads the file back. Whoever gets it may not have the project any more, so it has to be right.
fn check<F>(file: &[u8], items: &[Item<'_, F>], mesh: FindMesh<'_, F>) -> Result<(), Failure> {
    let wrong = || Failure::refused("The file didn't come out right, so it wasn't saved.");
    let model = Model::from_3mf(file).map_err(|_| wrong())?;
    let mut found = model.objects.iter();
    for (item, object) in items
        .iter()
        .flat_map(|item| item.objects.iter().map(move |o| (item, o)))
    {
        let back = found.next().ok_or_else(wrong)?;
        let place = item
            .place()?
            .after(&object.transform)
            .map_err(Failure::refused)?;
        let same = *back.mesh == *mesh(&object.mesh)?
            && back.transform == place
            && back.printable == object.printable;
        if !same {
            return Err(wrong());
        }
    }
    let ours = model.notes.is_some_and(|notes| notes.json.len() > 2);
    if found.next().is_some() || !ours {
        return Err(wrong());
    }
    Ok(())
}
