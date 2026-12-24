//! A copy of the whole library in one file, and the way back. There are no keys in it: those are only
//! in the system's password store, and the library just knows their names.

use crate::{
    Check, Progress,
    pack::{self, Entry, List, Reader},
    refuse,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use studio_core::{Changes, Error, Store, folder_of, place_file};

/// What the names of backups end with.
pub const BACKUP_ENDING: &str = "studio-backup";
const KIND: &str = "vocs-3d-studio-backup";
const VERSION: u32 = 1;
const DATABASE: &str = "studio.sqlite3";
const FILES: &str = "files/";

/// What a backup says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFacts {
    /// Which Studio made it.
    pub studio: String,
    /// When, such as `2026-12-24T10:20:30Z`.
    pub made_at: String,
    pub projects: u64,
    /// How large everything in it is.
    pub bytes: u64,
}

fn stored(sha256: &str) -> String {
    format!("{FILES}{sha256}")
}

/// Writes a backup to `to`. What's there already is only replaced once the new one is complete.
/// Studio can be used in the meantime: it's the library as it was at the beginning.
pub fn write_backup(
    store: &Store,
    to: &Path,
    progress: Progress<'_>,
    check: Check<'_>,
) -> Result<BackupFacts, Error> {
    if folder_of(to)?.starts_with(store.root()) {
        return Err(refuse(
            "That's inside the library. A backup is only of use somewhere else.",
        ));
    }
    let folder = store.work_folder()?;
    let copy = folder.path().join(DATABASE);
    let copied = store.copy_database(&copy)?;
    let mut files = vec![pack::entry(DATABASE, &copy, check)?];
    files.extend(copied.files.iter().map(|(sha256, size)| Entry {
        name: stored(sha256),
        size: *size,
        sha256: sha256.clone(),
    }));
    let about = BackupFacts {
        studio: env!("CARGO_PKG_VERSION").to_owned(),
        made_at: copied.now.clone(),
        projects: copied.projects,
        bytes: files.iter().map(|file| file.size).sum(),
    };
    let list = List {
        kind: KIND.to_owned(),
        version: VERSION,
        about,
        files,
    };
    let open = |file: &Entry| -> Result<Box<dyn Read>, Error> {
        Ok(Box::new(if file.name == DATABASE {
            File::open(&copy)?
        } else {
            store.open_file(&file.sha256, file.size)?
        }))
    };
    let write = |to: &mut File| pack::write(to, &list, &open, progress, check);
    place_file(to, write, check)?;
    Ok(list.about)
}

/// What a backup says about itself, to ask the user whether it's the right one. That it's complete is
/// only certain once it's restored.
pub fn look_at_backup(from: &Path) -> Result<BackupFacts, Error> {
    Ok(Reader::open(from, KIND, VERSION)?.list.about)
}

/// Makes a library of a backup. It takes the place of this one the next time Studio opens, and this
/// one is kept. Nothing changes if anything is wrong with the backup.
pub fn restore_backup(
    store: &Store,
    from: &Path,
    progress: Progress<'_>,
    check: Check<'_>,
) -> Result<BackupFacts, Error> {
    let backup: Reader<BackupFacts> = Reader::open(from, KIND, VERSION)?;
    let about = backup.list.about.clone();
    let new = store.new_library()?;
    let mut complete = false;
    let mut take = |file: &Entry, content: &mut dyn Read| {
        if file.name == DATABASE {
            complete = true;
            new.add_database(&file.sha256, file.size, content)
        } else if file.name == stored(&file.sha256) {
            new.add_file(&file.sha256, file.size, content)
        } else {
            Err(refuse("There's something in it that doesn't belong there."))
        }
    };
    backup.each(&mut take, progress, check)?;
    if !complete {
        return Err(refuse("There's no library in it."));
    }
    check()?;
    new.finish(|store| store.save(nothing_goes_on))?;
    Ok(about)
}

/// Uses a library again that was replaced, from the next time Studio opens.
pub fn go_back(store: &Store, name: &str) -> Result<(), Error> {
    store.go_back_to(name, |store| store.save(nothing_goes_on))
}

/// Time has passed since a library was used. So nothing goes to a printer, and nothing is ordered,
/// until somebody has looked.
fn nothing_goes_on(changes: &Changes<'_>) -> Result<(), Error> {
    studio_printer::records::hold_all(changes)?;
    studio_providers::made::stop_all(changes)
}

/// A name for a new backup, such as `Vocs 3D Studio 2026-12-24.studio-backup`.
pub fn backup_name(day: &str) -> PathBuf {
    PathBuf::from(format!("Vocs 3D Studio {day}.{BACKUP_ENDING}"))
}
