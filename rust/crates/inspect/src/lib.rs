//! Looks for things in a model that often go wrong when it's printed. It can't promise that
//! something will print, only point at places to look at.

mod boxes;
mod distance;
mod groups;
mod inside;
mod job;
mod overhang;
mod plate;
mod relation;
mod sections;
mod surface;

pub use job::{INSPECT, inspect_plate, printing, work};
pub use overhang::Overhang;
pub use plate::{PairReport, PartReport, Piece, Report, Settings, inspect};
pub use sections::{CUTS, Sections, Spot, Start};
pub use surface::{Kind, MAX_FOUND, Pair, Place, Trouble};
