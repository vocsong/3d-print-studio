//! Turns a model file into a new project.
//!
//! Reading happens in a second copy of the program, the worker. If a damaged file crashes the
//! CAD library, uses too much memory or never finishes, only the worker stops.

mod jobs;
mod read;
mod worker;

pub use jobs::{IMPORT, Imported, import, import_file_name, queue_import, save_import};
pub use read::{Format, MAX_MODEL_BYTES};
pub use worker::{Limits, WORKER_FLAG, Worker, guard_worker, run_worker};
