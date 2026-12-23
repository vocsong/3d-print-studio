//! Changes to what's on the plates.
//!
//! An edit never changes the scene it starts from. It gives back a new one, or a reason why not.

mod place;
mod plates;

use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt, sync::Arc};
use studio_mesh::{
    MAX_COORDINATE, MAX_MODEL_TRIANGLES, MAX_OBJECTS, MAX_PAINTED, Mesh, MeshError, Transform,
};
use studio_scene::{Object, Scene};

pub const MAX_TURN: f64 = 3600.0;
pub const SMALLEST_SCALE: f64 = 0.0001;
pub const LARGEST_SCALE: f64 = 1000.0;
/// Between objects, and around the edge of the bed, when arranging.
pub const MAX_GAP: f64 = 100.0;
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
    /// Puts everything on the plate in rows, starting at the front left corner of the bed.
    Arrange {
        plate: String,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    Z,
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

/// Finds the mesh in a file.
pub type FindMesh<'a, F> = &'a dyn Fn(&F) -> Option<Arc<Mesh>>;

/// Does an edit that only needs to know where things are.
pub fn apply<F: Clone>(scene: &Scene<F>, edit: &Edit, mesh: FindMesh<'_, F>) -> Result<Scene<F>> {
    let mut scene = scene.clone();
    Editor {
        scene: &mut scene,
        mesh,
    }
    .run(edit, true)?;
    check_limits(&scene)?;
    Ok(scene)
}

struct Editor<'a, F> {
    scene: &'a mut Scene<F>,
    mesh: FindMesh<'a, F>,
}

impl<F: Clone> Editor<'_, F> {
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

    fn mesh_of(&self, object: &Object<F>) -> Result<Arc<Mesh>> {
        (self.mesh)(&object.mesh)
            .ok_or_else(|| EditError::new("A shape hasn't been read yet. Try again in a moment."))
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
        "A project can have up to 500,000 triangles.",
    )?;
    let painted: usize = objects.iter().map(Object::painted).sum();
    need(
        painted <= MAX_PAINTED,
        "A project can have up to 30,000 painted triangles.",
    )?;
    scene
        .check()
        .map_err(|error| EditError::new(error.to_string()))
}

impl Edit {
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
            Self::Arrange { .. } => "Arranged a plate".to_owned(),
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
        }
    }
}
