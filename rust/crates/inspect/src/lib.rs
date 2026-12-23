//! Looks for things in a model that often go wrong when it's printed, and measures it. It can't
//! promise that something will print, only point at places to look at.

mod boxes;
mod exact;
mod job;
mod overhang;
mod plate;
mod relation;
mod sections;
mod side;
mod surface;

pub use exact::{Exact, MEASURE, exact, is_exact, measure};
pub use job::{INSPECT, inspect_plate, printing, work};
pub use overhang::Overhang;
pub use plate::{PairReport, PartReport, Piece, Report, Settings, inspect};
pub use relation::{Relation, Touch, relation};
pub use sections::{CUTS, Sections, Spot, sections};
pub use side::{Between, Form, MeshSide, Near, Side, compare, side, snap};
pub use surface::{MAX_FOUND, Pair, Placed, Trouble, between, within};
