//! Looking after the library: backups, moving projects between computers, and a report for when
//! something is wrong.

mod backup;
mod pack;

pub use backup::{
    BACKUP_ENDING, BackupFacts, backup_name, go_back, look_at_backup, restore_backup, write_backup,
};

use studio_core::Error;

/// How far something slow is, in bytes: what's done, and all of it.
pub type Progress<'a> = &'a (dyn Fn(u64, u64) + Sync);
/// Fails once nobody wants it any more.
pub type Check<'a> = &'a dyn Fn() -> Result<(), Error>;

fn refuse(text: &str) -> Error {
    Error::Job(text.to_owned())
}
