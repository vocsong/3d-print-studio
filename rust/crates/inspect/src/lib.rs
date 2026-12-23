//! Looks for things in a model that often go wrong when it's printed.

mod boxes;
mod relation;
mod surface;

pub use relation::{Relation, Touch, relation};
pub use surface::{MAX_FOUND, Pair, Placed, Trouble, between, within};
