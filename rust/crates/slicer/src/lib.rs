//! Slicing: turning a plate into instructions for the printer. The slicing itself is done by Bambu
//! Studio, cut off from the network, and what comes out is checked before anyone gets to use it.

mod archive;
mod engine;
mod facts;
mod input;
mod job;
mod layers;
#[cfg(any(test, feature = "made-up"))]
mod made_up;
mod plan;
mod presets;
mod run;
pub mod sandbox;
pub mod toolpath;

pub use archive::{Opened, Summary, open_slice};
#[cfg(feature = "made-up")]
pub use engine::made_up_engine;
pub use engine::{Engine, Names, PROGRAM, Profile, ROOM, readable};
pub use facts::{Brim, Facts};
pub use job::{
    SLICE, Slice, SliceRequest, Sliced, UsedProfile, find_slicer, queue_slice, read_slice,
    save_slice, slice, slice_request, slice_result, work,
};
pub use layers::{AIR, Air};
#[cfg(feature = "made-up")]
pub use made_up::made_up_slice;
pub use plan::{left_out, material, obstacles, parts};

use sha2::{Digest as _, Sha256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
