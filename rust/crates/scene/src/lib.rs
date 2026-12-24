//! What's on the plates of a project. Each revision saves one whole scene.
//!
//! Shapes and pictures are too big to save here, so the scene names the files that hold them.
//! `F` is that name: a database number once the scene is saved, or a file name before that.

mod compare;
mod filament;
mod notes;
mod recipe;

pub use compare::{Change, Difference, What, compare};
pub use filament::{Filament, Force, LostPaint};
pub use notes::{FileNotes, moved_to_plate, plate_place};
pub use recipe::{Base, DIMENSIONS, EdgeKind, Edges, Holes, Recipe};

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};
use studio_mesh::{
    Bounds, Colour, MAX_COORDINATE, MAX_OBJECTS, MAX_PAINTED, MAX_TRIANGLES, Mesh, Report, Role,
    Sampler, Source, Status, Transform,
};

/// Objects, groups and filaments are numbered from 1, and new ones get the next number. Nobody ever
/// gets this far, and with larger numbers there wouldn't be a next one.
pub const MAX_NUMBER: u32 = 1_000_000_000;

/// Names of parts in a sentence, such as "Cube", "Cube and Lid" or "Cube, Lid and 5 more parts".
pub fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, other] => format!("{one} and {other}"),
        [one, other, third] => format!("{one}, {other} and {third}"),
        [one, other, rest @ ..] => format!("{one}, {other} and {} more parts", rest.len()),
    }
}

/// Goes up when the saved form changes, so an older Studio won't misread a newer scene.
pub const FORMAT: u32 = 1;
pub const MAX_FILAMENTS: usize = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene<F> {
    pub format: u32,
    pub objects: Vec<Object<F>>,
    pub plates: Vec<Plate>,
    pub filaments: Vec<Filament>,
    /// The files that objects came from, oldest first. None is ever removed.
    pub imports: Vec<Import<F>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object<F> {
    pub id: u32,
    pub name: String,
    pub transform: Transform,
    /// A binary STL file. Painted triangles are counted in its order.
    pub mesh: F,
    /// The exact CAD shape, for objects that have one.
    pub solid: Option<F>,
    pub report: Report,
    /// Where the object is, after `transform`.
    pub bounds: Bounds,
    pub role: Role,
    pub printable: bool,
    /// A [`Filament::id`].
    pub filament: Option<u32>,
    pub colour: Option<Colour>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub face_filaments: BTreeMap<u32, u32>,
    /// Where supports must or mustn't go. Only kept here so far: no slicer gets it yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub support_paint: BTreeMap<u32, Force>,
    /// The same for the seam, where each layer starts and ends.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seam_paint: BTreeMap<u32, Force>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub corner_colours: BTreeMap<u32, [Colour; 3]>,
    /// Another slicer's painting, kept as it was written because we can't interpret it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vendor_paint: BTreeMap<u32, BTreeMap<String, String>>,
    /// Another slicer's use for this part. Such parts never print.
    pub vendor_role: Option<String>,
    /// Paint that was lost when the shape under it changed. It stays until the user has seen it.
    #[serde(default, skip_serializing_if = "LostPaint::is_empty")]
    pub lost_paint: LostPaint,
    /// It was made by a machine that only knows its shape. It stays until the user has seen how
    /// large it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub size_unknown: bool,
    /// How the shape was made, for parts made here from dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<Recipe>,
    pub texture: Option<Texture<F>>,
    /// Objects with the same number belong together, such as the parts of one lamp.
    #[serde(default)]
    pub group: Option<u32>,
    /// A position in [`Scene::imports`].
    pub import: Option<usize>,
    pub source: Option<Source>,
}

/// How many bytes say where a picture sits on one triangle: two 32-bit numbers for each corner.
pub const PLACE_BYTES: usize = 24;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Texture<F> {
    /// A PNG file.
    pub image: F,
    /// Where each corner of each triangle sits on the image. See [`PLACE_BYTES`].
    pub corners: F,
    pub sampler: Sampler,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plate {
    pub id: String,
    pub name: Option<String>,
    /// [`Object::id`]s.
    pub objects: Vec<u32>,
}

/// What one of a scene's files is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileKind {
    Mesh,
    Solid,
    Picture,
    /// Where a picture sits on a mesh.
    PicturePlaces,
    /// What something was imported from.
    Original,
}

impl FileKind {
    /// What the library calls it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mesh => "mesh",
            Self::Solid => "solid",
            Self::Picture => "texture",
            Self::PicturePlaces => "texture corners",
            Self::Original => "original",
        }
    }
}

/// What we learned from an imported file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Import<F> {
    /// The original file, once it's in the library.
    pub file: Option<F>,
    pub file_name: String,
    /// The unit the file was made in, as the file names it.
    pub unit: String,
    /// Print settings the file suggests. They're only shown, never used.
    pub settings: BTreeMap<String, f64>,
    /// What was kept, changed or left out.
    pub findings: Vec<Finding>,
    /// Parts of the file that weren't read at all.
    pub unread_parts: Vec<String>,
    /// Where the user got it, if they said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

/// Where a file comes from, in the user's own words or those of a website. Nobody checked them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// The name of a website or a service.
    pub site: String,
    /// A link to the model there.
    pub page: Option<String>,
    pub title: Option<String>,
    pub creator: Option<String>,
    pub licence: Option<String>,
    /// Where that licence can be read, or how somebody knows.
    pub evidence: Option<String>,
    /// A machine made it, so nobody knows how large it's meant to be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub feature: String,
    pub status: Status,
    pub detail: String,
}

impl<F> Object<F> {
    /// Whether what it says about its shape is true.
    pub fn describes(&self, mesh: &Mesh) -> bool {
        let bounds = mesh.placed_bounds(&self.transform);
        self.report == mesh.report() && bounds.is_ok_and(|bounds| bounds == self.bounds)
    }
}

/// The scene contradicts itself or was saved by a newer version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadScene(&'static str);

impl fmt::Display for BadScene {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The project's contents can't be used: {}.", self.0)
    }
}

impl std::error::Error for BadScene {}

impl<F> Scene<F> {
    /// The numbers of everything that has one.
    fn numbers(&self) -> impl Iterator<Item = u32> {
        let objects = self.objects.iter();
        let objects = objects.flat_map(|object| [Some(object.id), object.group]);
        let filaments = self.filaments.iter().map(|filament| Some(filament.id));
        objects.chain(filaments).flatten()
    }

    /// One plate with nothing on it, and a filament to start with.
    pub fn blank() -> Self {
        Self {
            format: FORMAT,
            objects: Vec::new(),
            plates: vec![Plate {
                id: "1".to_owned(),
                name: None,
                objects: Vec::new(),
            }],
            filaments: vec![Filament {
                id: 1,
                material: "PLA".to_owned(),
                name: None,
                colour: [0xD8, 0xDD, 0xD9, 0xFF],
            }],
            imports: Vec::new(),
        }
    }

    /// Call this on every scene that was read from somewhere, before using it.
    pub fn check(&self) -> Result<(), BadScene> {
        let need = |good: bool, problem| if good { Ok(()) } else { Err(BadScene(problem)) };
        need(self.format == FORMAT, "a different version saved it")?;
        need(self.objects.len() <= MAX_OBJECTS, "it has too many objects")?;
        need(
            (1..=MAX_OBJECTS).contains(&self.plates.len()),
            "it has no plates, or too many",
        )?;
        need(
            self.filaments.len() <= MAX_FILAMENTS,
            "it has too many filaments",
        )?;

        let filaments: HashSet<_> = self.filaments.iter().map(|filament| filament.id).collect();
        let plates: HashSet<_> = self.plates.iter().map(|plate| &plate.id).collect();
        let mut objects: HashSet<_> = self.objects.iter().map(|object| object.id).collect();
        need(
            filaments.len() == self.filaments.len()
                && plates.len() == self.plates.len()
                && objects.len() == self.objects.len(),
            "two things in it have the same number",
        )?;
        need(
            self.numbers().all(|number| number <= MAX_NUMBER),
            "a number in it is too large",
        )?;
        for id in self.plates.iter().flat_map(|plate| &plate.objects) {
            need(objects.remove(id), "an object is missing or on two plates")?;
        }
        need(objects.is_empty(), "an object isn't on any plate")?;

        for object in &self.objects {
            let report = &object.report;
            let sound = report.boundary_edges == 0
                && report.non_manifold_edges == 0
                && report.degenerate == 0;
            need(
                (1..=MAX_TRIANGLES).contains(&report.triangles)
                    && report.degenerate < report.triangles
                    && (1..=report.triangles).contains(&report.components)
                    && report.watertight == sound
                    && report
                        .volume
                        .is_none_or(|volume| volume > 0.0 && sound && report.winding_consistent),
                "an object's measurements contradict each other",
            )?;
            let within = |value: &f64| value.abs() <= MAX_COORDINATE;
            let Bounds { min, max } = object.bounds;
            need(
                min.iter().chain(&max).all(within) && min.iter().zip(&max).all(|(a, b)| a <= b),
                "an object's size doesn't make sense",
            )?;
            need(
                object
                    .recipe
                    .as_ref()
                    .is_none_or(|recipe| recipe.check().is_ok()),
                "a part's dimensions can't be used",
            )?;
            need(
                object.vendor_role.is_none() || !object.printable,
                "it would print a part that another slicer uses as a tool",
            )?;
            need(
                object
                    .last_painted()
                    .is_none_or(|face| (face as usize) < object.report.triangles),
                "a painted triangle is missing",
            )?;
            need(
                object.painted() <= MAX_PAINTED,
                "an object has too many painted triangles",
            )?;
            need(
                object.lost_paint.is_plausible(),
                "it says that more paint was lost than there can be",
            )?;
            let mut used = object.filament.iter().chain(object.face_filaments.values());
            need(
                used.all(|id| filaments.contains(id)),
                "a filament is missing",
            )?;
            need(
                object
                    .import
                    .is_none_or(|import| import < self.imports.len()),
                "it doesn't say where an object came from",
            )?;
        }
        Ok(())
    }

    /// Puts another scene's contents in this one too, under new numbers.
    ///
    /// If it has a single plate, its objects go onto `plate`. Otherwise its plates come after
    /// the ones here.
    pub fn take_in(&mut self, other: Self, plate: usize) {
        let first = |ids: &mut dyn Iterator<Item = u32>| ids.max().unwrap_or(0) + 1;
        let next_object = first(&mut self.objects.iter().map(|object| object.id));
        let next_group = first(&mut self.objects.iter().filter_map(|object| object.group));
        let imports = self.imports.len();

        // The same filament in both stays one filament.
        let mut filaments = BTreeMap::new();
        for filament in other.filaments {
            let same = self.filaments.iter().find(|known| {
                known.material == filament.material
                    && known.colour == filament.colour
                    && known.name == filament.name
            });
            let id = same.map_or_else(
                || first(&mut self.filaments.iter().map(|known| known.id)),
                |known| known.id,
            );
            filaments.insert(filament.id, id);
            if self.filaments.iter().all(|known| known.id != id) {
                self.filaments.push(Filament { id, ..filament });
            }
        }

        let mut objects = BTreeMap::new();
        for (position, mut object) in other.objects.into_iter().enumerate() {
            let id = next_object + position as u32;
            objects.insert(object.id, id);
            object.id = id;
            object.group = object.group.map(|group| next_group + group);
            object.import = object.import.map(|import| imports + import);
            object.filament = object.filament.map(|filament| filaments[&filament]);
            for filament in object.face_filaments.values_mut() {
                *filament = filaments[filament];
            }
            self.objects.push(object);
        }
        self.imports.extend(other.imports);

        let one_plate = other.plates.len() == 1;
        for new in other.plates {
            let ids = new.objects.iter().map(|id| objects[id]);
            if one_plate {
                self.plates[plate].objects.extend(ids);
                continue;
            }
            let objects = ids.collect();
            let taken = |id: &str| self.plates.iter().any(|plate| plate.id == id);
            let id = if taken(&new.id) {
                let mut numbers = (1..).map(|number: usize| number.to_string());
                numbers
                    .find(|id| !taken(id))
                    .expect("numbers never run out")
            } else {
                new.id
            };
            self.plates.push(Plate {
                id,
                name: new.name,
                objects,
            });
        }
    }

    /// The same scene with each file named another way.
    pub fn map_files<G, E>(
        self,
        mut rename: impl FnMut(FileKind, F) -> Result<G, E>,
    ) -> Result<Scene<G>, E> {
        let mut objects = Vec::with_capacity(self.objects.len());
        for object in self.objects {
            objects.push(Object {
                id: object.id,
                name: object.name,
                transform: object.transform,
                mesh: rename(FileKind::Mesh, object.mesh)?,
                solid: match object.solid {
                    Some(solid) => Some(rename(FileKind::Solid, solid)?),
                    None => None,
                },
                report: object.report,
                bounds: object.bounds,
                role: object.role,
                printable: object.printable,
                filament: object.filament,
                colour: object.colour,
                face_filaments: object.face_filaments,
                support_paint: object.support_paint,
                seam_paint: object.seam_paint,
                corner_colours: object.corner_colours,
                vendor_paint: object.vendor_paint,
                vendor_role: object.vendor_role,
                lost_paint: object.lost_paint,
                size_unknown: object.size_unknown,
                recipe: object.recipe,
                texture: match object.texture {
                    Some(texture) => Some(Texture {
                        image: rename(FileKind::Picture, texture.image)?,
                        corners: rename(FileKind::PicturePlaces, texture.corners)?,
                        sampler: texture.sampler,
                    }),
                    None => None,
                },
                group: object.group,
                import: object.import,
                source: object.source,
            });
        }
        let mut imports = Vec::with_capacity(self.imports.len());
        for import in self.imports {
            imports.push(Import {
                file: match import.file {
                    Some(file) => Some(rename(FileKind::Original, file)?),
                    None => None,
                },
                file_name: import.file_name,
                unit: import.unit,
                settings: import.settings,
                findings: import.findings,
                unread_parts: import.unread_parts,
                origin: import.origin,
            });
        }
        Ok(Scene {
            format: self.format,
            objects,
            plates: self.plates,
            filaments: self.filaments,
            imports,
        })
    }
}
