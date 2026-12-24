//! Turns a model file into a new project.
//!
//! Reading happens in a second copy of the program, the worker. If a damaged file crashes the
//! CAD library, uses too much memory or never finishes, only the worker stops.

mod jobs;
mod read;

pub use jobs::{
    IMPORT, ImportRequest, Imported, Place, import, import_links, import_request, is_sliced,
    queue_import, save_import,
};
pub use read::{Format, MAX_MODEL_BYTES, work};
