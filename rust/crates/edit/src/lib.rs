//! Changes to what's on the plates.
//!
//! An edit never changes the scene it starts from. It gives back a new one, or a reason why not.

mod build;
mod letters;
mod pack;
mod paint;
mod patch;
mod picture;
mod place;
mod plates;
mod preview;
mod shape;
pub mod suggest;
mod work;
mod workshop;

pub use build::{build, build_exact, mesh_of};
pub use letters::{MAX_BLOCKS, MAX_LETTERS, MAX_ROWS};
pub use paint::{MAX_PALETTE, Paint, Stroke};
pub use picture::{MAX_PICTURE_BYTES, Shades};
pub use preview::{Preview, Saved, record};
pub use work::{EDIT, EditRequest, Edited, File, input_name, work};
pub use workshop::{FindMesh, Workshop};

use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt};
use studio_mesh::{
    Colour, MAX_COORDINATE, MAX_MODEL_TRIANGLES, MAX_OBJECTS, MAX_PAINTED, MeshError, Repair,
    Transform,
};
use studio_scene::{Filament, Object, Recipe, Scene};

pub const MAX_TURN: f64 = 3600.0;
pub const SMALLEST_SCALE: f64 = 0.0001;
pub const LARGEST_SCALE: f64 = 1000.0;
/// Between objects, and around the edge of the bed, when arranging.
pub const MAX_GAP: f64 = 100.0;
/// Of anything that's added or cut out, in millimetres.
pub const SHORTEST: f64 = 0.02;
pub const LONGEST: f64 = 10_000.0;
/// Cuts can be a little longer, so they go all the way through the longest part.
pub const LONGEST_CUT: f64 = LONGEST + 1.0;
/// Edits in one [`Edit::Several`].
const MAX_STEPS: usize = 32;

/// Lengths are in millimetres, angles in degrees, and places are on the plate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// All of them, one after the other, or none.
    Several {
        edits: Vec<Edit>,
    },

    Move {
        objects: Vec<u32>,
        by: [f64; 3],
    },
    /// Around X first, then Y, then Z. Each object turns around its own middle if `around` isn't
    /// given. The same goes for the next two.
    Turn {
        objects: Vec<u32>,
        degrees: [f64; 3],
        around: Option<[f64; 3]>,
    },
    Scale {
        objects: Vec<u32>,
        factors: [f64; 3],
        around: Option<[f64; 3]>,
    },
    Mirror {
        objects: Vec<u32>,
        axis: Axis,
        around: Option<[f64; 3]>,
    },
    /// Replaces where the object is, how it's turned and how large it is.
    Place {
        object: u32,
        transform: Transform,
    },
    DropToBed {
        objects: Vec<u32>,
        /// Keeps the parts of a group as they are to each other, so only the lowest one touches
        /// the bed.
        #[serde(default)]
        together: bool,
    },
    /// Moves the objects on each plate together, without changing their height.
    Centre {
        objects: Vec<u32>,
        at: [f64; 2],
    },
    /// Puts everything on the plate in rows, starting at the front left corner of the bed. Studio had
    /// this first, so there are versions that were made with it.
    Arrange {
        plate: String,
        bed: [f64; 2],
        gap: f64,
        margin: f64,
    },
    /// Puts everything on the plate close together, turned where that helps. Groups stay as they are.
    /// What doesn't fit goes on new plates. Without a plate, it's about all of them, and each gets
    /// parts of one filament.
    Pack {
        plate: Option<String>,
        bed: [f64; 2],
        gap: f64,
        margin: f64,
    },

    Duplicate {
        objects: Vec<u32>,
        by: [f64; 3],
        /// The same plate if it isn't given.
        plate: Option<String>,
    },
    Delete {
        objects: Vec<u32>,
    },
    Rename {
        object: u32,
        name: String,
    },
    MoveToPlate {
        objects: Vec<u32>,
        plate: String,
    },
    /// Makes them one thing to pick and move.
    Group {
        objects: Vec<u32>,
    },
    /// Takes apart every group they're in.
    Ungroup {
        objects: Vec<u32>,
    },
    AddPlate,
    RenamePlate {
        plate: String,
        name: String,
    },
    /// Only an empty plate, and never the last one.
    RemovePlate {
        plate: String,
    },

    /// Makes a part from dimensions.
    Create {
        recipe: Recipe,
        name: Option<String>,
        at: [f64; 3],
        plate: String,
    },
    /// Changes the dimensions, edges or holes of a part made from dimensions.
    Reshape {
        object: u32,
        recipe: Recipe,
    },
    /// Cuts along the plane through `point` that faces along `direction`.
    Cut {
        object: u32,
        point: [f64; 3],
        direction: [f64; 3],
        keep: Side,
    },
    /// Makes each separate piece an object of its own.
    Split {
        object: u32,
    },
    /// Pieces are numbered as in [`Mesh::bodies`].
    RemovePieces {
        object: u32,
        pieces: Vec<u32>,
    },
    /// The first object gets the result. The others go, unless `keep_tools` is true.
    Combine {
        how: How,
        objects: Vec<u32>,
        #[serde(default)]
        keep_tools: bool,
    },
    Drill {
        object: u32,
        start: [f64; 3],
        direction: [f64; 3],
        diameter: f64,
        depth: f64,
    },
    /// Cuts out a block that's square to the bed.
    CutBox {
        object: u32,
        corner: [f64; 3],
        size: [f64; 3],
    },
    /// Adds a plate underneath.
    AddBase {
        object: u32,
        thickness: f64,
        /// How far it sticks out all around.
        margin: f64,
        /// How far it reaches into the part.
        sink: f64,
    },
    AddText {
        text: String,
        put: Blocks,
    },
    AddPicture {
        /// Rows of 1 and 0, from the top.
        rows: Vec<String>,
        put: Blocks,
    },
    Repair {
        object: u32,
        fix_normals: bool,
        fill_small_holes: bool,
        smallest_piece: usize,
    },
    Simplify {
        object: u32,
        tolerance: f64,
    },

    AddFilament {
        material: String,
        name: Option<String>,
        colour: Colour,
    },
    /// Changes it everywhere it's used.
    ChangeFilament {
        filament: Filament,
    },
    /// Only one that nothing uses.
    RemoveFilament {
        filament: u32,
    },
    /// What whole objects are printed with. `None` leaves that open.
    Assign {
        objects: Vec<u32>,
        filament: Option<u32>,
    },
    /// Paint on a triangle wins over what its object is printed with.
    Paint {
        object: u32,
        strokes: Vec<Stroke>,
    },
    /// Brings objects down to a few filaments, picking the closest colour for each.
    ReduceFilaments {
        objects: Vec<u32>,
        filaments: Vec<u32>,
        /// Also for what has only a colour from the file.
        use_colours: bool,
        change_material: bool,
    },
    /// Paints triangles with the closest filament to the picture on them.
    PaintFromPicture {
        object: u32,
        filaments: Vec<u32>,
    },
    /// The user has seen that paint was lost.
    ForgetLostPaint {
        objects: Vec<u32>,
    },
    /// The user has seen how large these are, and that's right.
    AcceptSize {
        objects: Vec<u32>,
    },
}

/// Which side of a cut to keep. The front is the side its direction points to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Front,
    Back,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Join,
    /// The first object without the others.
    Subtract,
    /// Only where they overlap.
    Overlap,
}

/// Where text or a picture made of blocks goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blocks {
    /// The object to add it to, or `None` for a new one.
    pub onto: Option<u32>,
    /// Cuts it into the object instead of adding it.
    pub sink: bool,
    /// The bottom left corner, seen from above.
    pub at: [f64; 3],
    /// Of one block.
    pub size: f64,
    pub depth: f64,
    /// Only for a new object.
    pub name: Option<String>,
    pub plate: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    Z,
}

/// What else the user should know about an edit.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    /// Something gets lost, or isn't what they might expect.
    pub warning: bool,
}

/// Why an edit can't be done, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditError(String);

impl EditError {
    fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EditError {}

impl From<MeshError> for EditError {
    fn from(error: MeshError) -> Self {
        Self(error.to_string())
    }
}

type Result<T> = std::result::Result<T, EditError>;

fn need(good: bool, reason: &str) -> Result<()> {
    if good {
        Ok(())
    } else {
        Err(EditError::new(reason))
    }
}

/// Does an edit that only needs to know where things are. See [`Edit::needs_helper`].
pub fn apply<F: Clone>(scene: &Scene<F>, edit: &Edit, mesh: FindMesh<'_, F>) -> Result<Scene<F>> {
    let (scene, _) = reshape(scene, edit, &mut workshop::ReadOnly(mesh))?;
    Ok(scene)
}

/// Does any edit. Gives back the new scene, and what else the user should know.
pub fn reshape<F: Clone>(
    scene: &Scene<F>,
    edit: &Edit,
    workshop: &mut dyn Workshop<F>,
) -> Result<(Scene<F>, Vec<Note>)> {
    let mut scene = scene.clone();
    let mut notes = Vec::new();
    Editor {
        scene: &mut scene,
        workshop,
        notes: &mut notes,
    }
    .run(edit, true)?;
    // Both halves of a part can have the same thing to say.
    let mut said = HashSet::new();
    notes.retain(|note| said.insert(note.clone()));
    check_limits(&scene)?;
    Ok((scene, notes))
}

struct Editor<'a, F> {
    scene: &'a mut Scene<F>,
    workshop: &'a mut dyn Workshop<F>,
    notes: &'a mut Vec<Note>,
}

impl<F: Clone> Editor<'_, F> {
    fn tell(&mut self, text: impl Into<String>) {
        let (text, warning) = (text.into(), false);
        self.notes.push(Note { text, warning });
    }

    fn warn(&mut self, text: impl Into<String>) {
        let (text, warning) = (text.into(), true);
        self.notes.push(Note { text, warning });
    }

    fn run(&mut self, edit: &Edit, outermost: bool) -> Result<()> {
        match edit {
            Edit::Several { edits } => {
                need(
                    outermost && (1..=MAX_STEPS).contains(&edits.len()),
                    "That's too many changes at once.",
                )?;
                edits.iter().try_for_each(|edit| self.run(edit, false))
            }
            Edit::Move { objects, by } => self.move_by(objects, *by),
            Edit::Turn {
                objects,
                degrees,
                around,
            } => self.turn(objects, *degrees, *around),
            Edit::Scale {
                objects,
                factors,
                around,
            } => self.scale(objects, *factors, *around),
            Edit::Mirror {
                objects,
                axis,
                around,
            } => self.mirror(objects, *axis, *around),
            Edit::Place { object, transform } => self.place(*object, *transform),
            Edit::DropToBed { objects, together } => self.drop_to_bed(objects, *together),
            Edit::Centre { objects, at } => self.centre(objects, *at),
            Edit::Arrange {
                plate,
                bed,
                gap,
                margin,
            } => self.arrange(plate, *bed, *gap, *margin),
            Edit::Pack {
                plate,
                bed,
                gap,
                margin,
            } => self.pack(plate.as_deref(), *bed, *gap, *margin),
            Edit::Duplicate { objects, by, plate } => {
                self.duplicate(objects, *by, plate.as_deref())
            }
            Edit::Delete { objects } => self.delete(objects),
            Edit::Rename { object, name } => self.rename(*object, name),
            Edit::MoveToPlate { objects, plate } => self.move_to_plate(objects, plate),
            Edit::Group { objects } => self.group(objects),
            Edit::Ungroup { objects } => self.ungroup(objects),
            Edit::AddPlate => self.add_plate(),
            Edit::RenamePlate { plate, name } => self.rename_plate(plate, name),
            Edit::RemovePlate { plate } => self.remove_plate(plate),
            Edit::Create {
                recipe,
                name,
                at,
                plate,
            } => self.create(recipe, name.as_deref(), *at, plate),
            Edit::Reshape { object, recipe } => self.reshape(*object, recipe),
            Edit::Cut {
                object,
                point,
                direction,
                keep,
            } => self.cut(*object, *point, *direction, *keep),
            Edit::Split { object } => self.split(*object),
            Edit::RemovePieces { object, pieces } => self.remove_pieces(*object, pieces),
            Edit::Combine {
                how,
                objects,
                keep_tools,
            } => self.combine(*how, objects, *keep_tools),
            Edit::Drill {
                object,
                start,
                direction,
                diameter,
                depth,
            } => self.drill(*object, *start, *direction, *diameter, *depth),
            Edit::CutBox {
                object,
                corner,
                size,
            } => self.cut_box(*object, *corner, *size),
            Edit::AddBase {
                object,
                thickness,
                margin,
                sink,
            } => self.add_base(*object, *thickness, *margin, *sink),
            Edit::AddText { text, put } => {
                let name = put.name.as_deref().unwrap_or("Text");
                self.add_blocks(&letters::text(text)?, put, name)
            }
            Edit::AddPicture { rows, put } => {
                let name = put.name.as_deref().unwrap_or("Picture");
                self.add_blocks(&letters::picture(rows)?, put, name)
            }
            Edit::Repair {
                object,
                fix_normals,
                fill_small_holes,
                smallest_piece,
            } => {
                let options = Repair {
                    fix_normals: *fix_normals,
                    fill_small_holes: *fill_small_holes,
                    smallest_piece: *smallest_piece,
                };
                self.repair(*object, options)
            }
            Edit::Simplify { object, tolerance } => self.simplify(*object, *tolerance),
            Edit::AddFilament {
                material,
                name,
                colour,
            } => self.add_filament(material, name.as_deref(), *colour),
            Edit::ChangeFilament { filament } => self.change_filament(filament),
            Edit::RemoveFilament { filament } => self.remove_filament(*filament),
            Edit::Assign { objects, filament } => self.assign(objects, *filament),
            Edit::Paint { object, strokes } => self.paint(*object, strokes),
            Edit::ReduceFilaments {
                objects,
                filaments,
                use_colours,
                change_material,
            } => self.reduce_filaments(objects, filaments, *use_colours, *change_material),
            Edit::PaintFromPicture { object, filaments } => {
                self.paint_from_picture(*object, filaments)
            }
            Edit::ForgetLostPaint { objects } => self.forget_lost_paint(objects),
            Edit::AcceptSize { objects } => self.accept_size(objects),
        }
    }

    /// Their positions in the scene, in the order given.
    fn find(&self, ids: &[u32]) -> Result<Vec<usize>> {
        need(!ids.is_empty(), "Pick an object first.")?;
        let different: HashSet<_> = ids.iter().collect();
        need(different.len() == ids.len(), "An object is listed twice.")?;
        let position = |id: &u32| {
            let mut objects = self.scene.objects.iter();
            let found = objects.position(|object| object.id == *id);
            found.ok_or_else(|| EditError::new("One of the objects isn't there any more."))
        };
        ids.iter().map(position).collect()
    }

    fn find_plate(&self, id: &str) -> Result<usize> {
        let mut plates = self.scene.plates.iter();
        let found = plates.position(|plate| plate.id == id);
        found.ok_or_else(|| EditError::new("That plate isn't there any more."))
    }

    fn plate_of(&self, object: u32) -> usize {
        let mut plates = self.scene.plates.iter();
        plates
            .position(|plate| plate.objects.contains(&object))
            .expect("every object is on a plate")
    }
}

fn number_within(value: f64, low: f64, high: f64) -> bool {
    // Also false if it isn't a number.
    (low..=high).contains(&value)
}

fn usable_place(point: &[f64]) -> Result<()> {
    need(
        point
            .iter()
            .all(|value| number_within(*value, -MAX_COORDINATE, MAX_COORDINATE)),
        "That's too far away.",
    )
}

/// Whether a scene is sound and within the limits on a whole project.
pub fn check_limits<F>(scene: &Scene<F>) -> Result<()> {
    let objects = &scene.objects;
    need(
        objects.len() <= MAX_OBJECTS,
        "A project can have up to 128 objects.",
    )?;
    let triangles: usize = objects.iter().map(|object| object.report.triangles).sum();
    need(
        triangles <= MAX_MODEL_TRIANGLES,
        "A project can have up to 4,000,000 triangles.",
    )?;
    let painted: usize = objects.iter().map(Object::painted).sum();
    need(
        painted <= MAX_PAINTED,
        "A project can have up to 30,000 painted triangles. Simplify parts before painting them.",
    )?;
    scene
        .check()
        .map_err(|error| EditError::new(error.to_string()))
}

impl Edit {
    /// Whether it makes or changes shapes, or reads pictures, so the helper process has to do it.
    pub fn needs_helper(&self) -> bool {
        match self {
            Self::Several { edits } => edits.iter().any(Self::needs_helper),
            Self::Create { .. }
            | Self::Reshape { .. }
            | Self::Cut { .. }
            | Self::Split { .. }
            | Self::RemovePieces { .. }
            | Self::Combine { .. }
            | Self::Drill { .. }
            | Self::CutBox { .. }
            | Self::AddBase { .. }
            | Self::AddText { .. }
            | Self::AddPicture { .. }
            | Self::Repair { .. }
            | Self::Simplify { .. }
            | Self::PaintFromPicture { .. } => true,
            _ => false,
        }
    }

    fn forget_triangles(&mut self) {
        match self {
            Self::Several { edits } => edits.iter_mut().for_each(Self::forget_triangles),
            Self::Paint { strokes, .. } => {
                strokes
                    .iter_mut()
                    .for_each(|stroke| stroke.triangles.clear());
            }
            _ => {}
        }
    }

    fn reads_pictures(&self) -> bool {
        match self {
            Self::Several { edits } => edits.iter().any(Self::reads_pictures),
            _ => matches!(self, Self::PaintFromPicture { .. }),
        }
    }

    /// The plates of this scene that it does something to everything on.
    fn whole_plates<'a, F>(&'a self, scene: &'a Scene<F>) -> Vec<&'a str> {
        match self {
            Self::Several { edits } => {
                let edits = edits.iter();
                edits.flat_map(|edit| edit.whole_plates(scene)).collect()
            }
            Self::Arrange { plate, .. }
            | Self::Pack {
                plate: Some(plate), ..
            } => vec![plate],
            Self::Pack { plate: None, .. } => {
                scene.plates.iter().map(|plate| &plate.id[..]).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The objects it names. Arranging a plate names none.
    pub fn objects(&self) -> Vec<u32> {
        match self {
            Self::Several { edits } => edits.iter().flat_map(Self::objects).collect(),
            Self::Move { objects, .. }
            | Self::Turn { objects, .. }
            | Self::Scale { objects, .. }
            | Self::Mirror { objects, .. }
            | Self::DropToBed { objects, .. }
            | Self::Centre { objects, .. }
            | Self::Duplicate { objects, .. }
            | Self::Delete { objects }
            | Self::MoveToPlate { objects, .. }
            | Self::Group { objects }
            | Self::Ungroup { objects }
            | Self::Combine { objects, .. }
            | Self::Assign { objects, .. }
            | Self::ReduceFilaments { objects, .. }
            | Self::ForgetLostPaint { objects }
            | Self::AcceptSize { objects } => objects.clone(),
            Self::Place { object, .. }
            | Self::Rename { object, .. }
            | Self::Reshape { object, .. }
            | Self::Cut { object, .. }
            | Self::Split { object }
            | Self::RemovePieces { object, .. }
            | Self::Drill { object, .. }
            | Self::CutBox { object, .. }
            | Self::AddBase { object, .. }
            | Self::Repair { object, .. }
            | Self::Simplify { object, .. }
            | Self::Paint { object, .. }
            | Self::PaintFromPicture { object, .. } => vec![*object],
            Self::AddText { put, .. } | Self::AddPicture { put, .. } => {
                put.onto.into_iter().collect()
            }
            Self::Arrange { .. }
            | Self::Pack { .. }
            | Self::AddPlate
            | Self::RenamePlate { .. }
            | Self::RemovePlate { .. }
            | Self::Create { .. }
            | Self::AddFilament { .. }
            | Self::ChangeFilament { .. }
            | Self::RemoveFilament { .. } => Vec::new(),
        }
    }

    /// What it did, for the list of versions.
    pub fn summary(&self) -> String {
        let count = |objects: &[u32]| match objects.len() {
            1 => "an object".to_owned(),
            many => format!("{many} objects"),
        };
        match self {
            // The rest only tidies up after the first.
            Self::Several { edits } => edits.first().map_or_else(String::new, Self::summary),
            Self::Move { objects, .. } => format!("Moved {}", count(objects)),
            Self::Turn { objects, .. } => format!("Turned {}", count(objects)),
            Self::Scale { objects, .. } => format!("Resized {}", count(objects)),
            Self::Mirror { objects, .. } => format!("Mirrored {}", count(objects)),
            Self::Place { .. } => "Placed an object".to_owned(),
            Self::DropToBed { objects, .. } => format!("Dropped {} to the bed", count(objects)),
            Self::Centre { objects, .. } => format!("Centred {}", count(objects)),
            Self::Arrange { .. } | Self::Pack { plate: Some(_), .. } => {
                "Arranged a plate".to_owned()
            }
            Self::Pack { plate: None, .. } => "Arranged all plates".to_owned(),
            Self::Duplicate { objects, .. } => format!("Copied {}", count(objects)),
            Self::Delete { objects } => format!("Deleted {}", count(objects)),
            Self::Rename { name, .. } => format!("Renamed an object to {name}"),
            Self::MoveToPlate { objects, .. } => {
                format!("Moved {} to another plate", count(objects))
            }
            Self::Group { objects } => format!("Grouped {}", count(objects)),
            Self::Ungroup { .. } => "Took a group apart".to_owned(),
            Self::AddPlate => "Added a plate".to_owned(),
            Self::RenamePlate { name, .. } => format!("Renamed a plate to {name}"),
            Self::RemovePlate { .. } => "Removed a plate".to_owned(),
            Self::Create { recipe, .. } => format!("Made a {}", recipe.base.name().to_lowercase()),
            Self::Reshape { .. } => "Changed a part's dimensions".to_owned(),
            Self::Cut { .. } => "Cut an object".to_owned(),
            Self::Split { .. } => "Split an object into its pieces".to_owned(),
            Self::RemovePieces { .. } => "Removed pieces of an object".to_owned(),
            Self::Combine { how, objects, .. } => match how {
                How::Join => format!("Joined {}", count(objects)),
                How::Subtract => "Subtracted from an object".to_owned(),
                How::Overlap => format!("Kept where {} overlap", count(objects)),
            },
            Self::Drill { .. } => "Drilled a hole".to_owned(),
            Self::CutBox { .. } => "Cut an opening".to_owned(),
            Self::AddBase { .. } => "Added a base".to_owned(),
            Self::AddText { put, .. } => (if put.sink {
                "Cut in text"
            } else {
                "Added text"
            })
            .to_owned(),
            Self::AddPicture { put, .. } => (if put.sink {
                "Cut in a picture"
            } else {
                "Added a picture"
            })
            .to_owned(),
            Self::Repair { .. } => "Repaired an object".to_owned(),
            Self::Simplify { .. } => "Simplified an object".to_owned(),
            Self::AddFilament { .. } => "Added a filament".to_owned(),
            Self::ChangeFilament { .. } => "Changed a filament".to_owned(),
            Self::RemoveFilament { .. } => "Removed a filament".to_owned(),
            Self::Assign { objects, .. } => format!("Changed the filament of {}", count(objects)),
            Self::Paint { .. } => "Painted an object".to_owned(),
            Self::ReduceFilaments { .. } => "Used fewer filaments".to_owned(),
            Self::PaintFromPicture { .. } => "Painted an object from its picture".to_owned(),
            Self::ForgetLostPaint { .. } => "Accepted that paint was lost".to_owned(),
            Self::AcceptSize { objects } => format!("Set the size of {}", count(objects)),
        }
    }
}
