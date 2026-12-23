//! Looks for things in a model that often go wrong when it's printed. It can't promise that
//! something will print, only point at places to look at.

mod boxes;
mod job;
mod overhang;
mod plate;
mod relation;
mod sections;
mod surface;

pub use job::{INSPECT, inspect_plate, printing, work};
pub use overhang::Overhang;
pub use plate::{PairReport, PartReport, Piece, Report, Settings, inspect};
pub use relation::{Relation, Touch, relation};
pub use sections::{CUTS, Sections, Spot, sections};
pub use surface::{MAX_FOUND, Pair, Placed, Trouble, between, within};
