//! Looking after the library: backups, moving projects between computers, deleting what isn't wanted
//! any more, and a report for when something is wrong.

mod backup;
mod computer;
mod discard;
pub mod filament;
mod log;
mod pack;
mod pass_on;
mod places;
mod project;
mod report;
mod schedule;
mod watch;

pub use backup::{
    BACKUP_ENDING, BackupFacts, backup_name, go_back, look_at_backup, restore_backup, write_backup,
};

pub use computer::{free_space, on_same_drive};
pub use discard::{count_old_work, delete_old_work, delete_projects};
pub use log::{Log, closed, watch};
pub use places::{Place, Places, Room, find_room};
pub use project::{PROJECT_ENDING, open_project, save_project};
pub use report::{Seen, report};
pub use schedule::{Plan, back_up, backup_plan, is_backup_due, last_backup, plan_backups};
pub use watch::{Taken, Watcher, watch_folder, watched_folder};

use studio_core::Error;

/// How far something slow is, in bytes: what's done, and all of it.
pub type Progress<'a> = &'a (dyn Fn(u64, u64) + Sync);
/// Fails once nobody wants it any more.
pub type Check<'a> = &'a dyn Fn() -> Result<(), Error>;

fn refuse(text: &str) -> Error {
    Error::Job(text.to_owned())
}
