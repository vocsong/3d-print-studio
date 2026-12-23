//! What Studio adds to the 3MF files it writes.

use crate::Scene;
use serde::{Deserialize, Serialize};

/// Everything about a project that a 3MF file has no place for, such as plates and paint for
/// supports. Opening the file again gives back the same project. Other programs ignore this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileNotes {
    /// The SHA-256 of the model in the same file. If another program changed that, these notes
    /// are out of date.
    pub model: String,
    /// The shapes are in the model, so here each is a number: how many come before it there.
    pub scene: Scene<usize>,
}
