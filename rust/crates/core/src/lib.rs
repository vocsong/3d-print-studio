//! Studio's saved data: files, projects, their revisions, and background jobs.
//!
//! One running app owns a data folder at a time. That is what makes recovery simple: when a
//! folder opens, anything still marked as running belongs to an app that stopped.

mod assets;
mod day;
mod error;
mod jobs;
mod json;
mod library;
mod moving;
mod place;
mod projects;
mod records;
mod replace;
mod secrets;
mod settings;
mod totals;
mod unused;

pub use assets::{Asset, MAX_ASSET_BYTES, StagedAsset};
pub use day::day;
pub use error::Error;
pub use jobs::{Job, JobState, MAX_ATTEMPTS, RunningJob, WorkFolder};
pub use json::read_strictly;
pub use library::{Details, Filter, Labels, MAX_COLLECTION, MAX_TAG, MAX_TAGS, MAX_TITLE, Shelf};
pub use moving::{delete_library, finish_move, is_library};
pub use place::{delete_unfinished, folder_of, place_file};
pub use projects::{Past, Project, ProjectPicture, Revision, Steps, Version};
pub use records::{Owned, Record};
pub use replace::{Copied, NewLibrary, OldLibrary};
pub use secrets::{MemorySecrets, Secret, SecretError, Secrets, SystemSecrets};
pub use totals::Totals;
pub use unused::Amount;

use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::{
    collections::hash_map::RandomState,
    fs::{self, File, TryLockError},
    hash::BuildHasher as _,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64},
    },
    thread::{self, ThreadId},
};

const MIGRATIONS: &[(&str, &str)] = &[
    ("001_core", include_str!("../migrations/001_core.sql")),
    ("002_library", include_str!("../migrations/002_library.sql")),
    (
        "003_settings",
        include_str!("../migrations/003_settings.sql"),
    ),
    ("004_records", include_str!("../migrations/004_records.sql")),
    ("005_bin", include_str!("../migrations/005_bin.sql")),
    (
        "006_pictures",
        include_str!("../migrations/006_pictures.sql"),
    ),
];

macro_rules! ids {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub i64);
    )*};
}
ids!(AssetId, ProjectId, JobId, RecordId);

/// A name that nothing else has: 32 letters and digits.
pub fn new_name() -> String {
    let random = || RandomState::new().hash_one(0u8);
    format!("{:016x}{:016x}", random(), random())
}

pub struct Store {
    root: PathBuf,
    db: Mutex<Connection>,
    saving: Mutex<Option<ThreadId>>,
    next_incoming: AtomicU64,
    publishing: Mutex<()>,
    /// Files that were stored but don't belong to anything yet.
    held: unused::Held,
    active_jobs: jobs::Active,
    closing: AtomicBool,
    // Last, so the folder stays ours until the database has closed.
    _owner: Owner,
}

/// Nobody else can open the folder while this is there.
struct Owner(File);

impl Drop for Owner {
    /// Closing the file isn't always enough. On a Mac, a program that's just being started is a copy
    /// of this one for a moment, and has it open too.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Changes that are saved together, or not at all. Read through this, not the [`Store`], while
/// making a change: the store is busy until the change ends.
pub struct Changes<'a> {
    tx: Transaction<'a>,
    root: &'a Path,
}

/// Remembers which thread is making a change, so it can't wait for itself forever.
struct Saving<'a>(&'a Mutex<Option<ThreadId>>);

impl Drop for Saving<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Store {
    /// Opens or creates a data folder. Fails with [`Error::InUse`] while another app has it open.
    pub fn open(root: &Path) -> Result<Self, Error> {
        create_private_dir(root)?;
        let root = root.canonicalize()?;
        let owner = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("studio.lock"))?;
        match owner.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::InUse),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let owner = Owner(owner);
        replace::exchange(&root)?;
        for name in ["assets", "incoming", "work"] {
            create_private_dir(&root.join(name))?;
        }
        // Only a stopped app could have left these behind.
        for name in ["incoming", "work"] {
            clear_dir(&root.join(name))?;
        }

        let mut db = Connection::open(root.join("studio.sqlite3"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        // On macOS a normal sync can leave writes in the drive's cache. Ignored elsewhere.
        db.pragma_update(None, "fullfsync", true)?;
        db.pragma_update(None, "checkpoint_fullfsync", true)?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "trusted_schema", false)?;
        migrate(&mut db, MIGRATIONS)?;

        let store = Self {
            root,
            db: Mutex::new(db),
            saving: Mutex::new(None),
            next_incoming: AtomicU64::new(0),
            publishing: Mutex::new(()),
            held: unused::Held::default(),
            active_jobs: jobs::Active::default(),
            closing: AtomicBool::new(false),
            _owner: owner,
        };
        store.save(|changes| jobs::recover(changes, None))?;
        Ok(store)
    }

    /// Saves everything `change` does, or nothing if it fails.
    pub fn save<T>(
        &self,
        change: impl FnOnce(&Changes<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut db = self.db()?;
        let me = thread::current().id();
        *self.saving.lock().unwrap_or_else(PoisonError::into_inner) = Some(me);
        let _saving = Saving(&self.saving);
        let changes = Changes {
            tx: db.transaction_with_behavior(TransactionBehavior::Immediate)?,
            root: &self.root,
        };
        let value = change(&changes)?;
        changes.tx.commit()?;
        Ok(value)
    }

    fn db(&self) -> Result<MutexGuard<'_, Connection>, Error> {
        let saving = *self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        if saving == Some(thread::current().id()) {
            return Err(Error::Nested);
        }
        // A panic mid-change rolls its transaction back, so the connection is still good.
        Ok(self.db.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn migrate(db: &mut Connection, migrations: &[(&str, &str)]) -> Result<(), Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (name TEXT PRIMARY KEY, sha256 TEXT NOT NULL)",
    )?;
    let applied: Vec<(String, String)> = tx
        .prepare("SELECT name, sha256 FROM schema_migrations")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if applied
        .iter()
        .any(|(name, _)| !migrations.iter().any(|(known, _)| known == name))
    {
        return Err(Error::NewerData);
    }
    for (name, sql) in migrations {
        let sha256 = hex(&Sha256::digest(sql));
        match applied.iter().find(|(done, _)| done == name) {
            Some((_, found)) if *found == sha256 => {}
            Some(_) => return Err(Error::ChangedMigration(name.to_string())),
            None => {
                tx.execute_batch(sql)?;
                tx.execute(
                    "INSERT INTO schema_migrations (name, sha256) VALUES (?1, ?2)",
                    (name, sha256),
                )?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Reads JSON from a column. `index` is only for the error.
fn read_json<T: DeserializeOwned>(index: usize, text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn create_private_dir(path: &Path) -> Result<(), Error> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(path)?)
}

fn clear_dir(path: &Path) -> Result<(), Error> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_run_once_and_refuse_changed_or_newer_data() {
        let mut db = Connection::open_in_memory().unwrap();
        let first = ("001", "CREATE TABLE a (x);");
        let second = ("002", "CREATE TABLE b (x);");
        migrate(&mut db, &[first]).unwrap();
        migrate(&mut db, &[first, second]).unwrap();
        migrate(&mut db, &[first, second]).unwrap();
        assert!(matches!(migrate(&mut db, &[first]), Err(Error::NewerData)));
        let edited = ("002", "CREATE TABLE c (x);");
        assert!(matches!(
            migrate(&mut db, &[first, edited]),
            Err(Error::ChangedMigration(name)) if name == "002"
        ));
    }

    #[test]
    fn commits_reach_the_drive() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let db = store.db().unwrap();
        let setting = |name| db.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
        // 2 is FULL.
        assert_eq!(setting("synchronous").unwrap(), 2);
        assert_eq!(setting("fullfsync").unwrap(), 1);
        assert_eq!(setting("checkpoint_fullfsync").unwrap(), 1);
    }

    #[test]
    fn a_closed_folder_is_free_even_if_something_still_has_the_lock_open() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let copy = store._owner.0.try_clone().unwrap();
        assert!(matches!(Store::open(folder.path()), Err(Error::InUse)));
        drop(store);
        drop(Store::open(folder.path()).unwrap());
        drop(copy);
    }

    #[test]
    fn projects_from_before_the_library_are_kept() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, &MIGRATIONS[..1]).unwrap();
        db.execute_batch("INSERT INTO projects (title, current_revision) VALUES ('Old', 1)")
            .unwrap();
        migrate(&mut db, MIGRATIONS).unwrap();
        let read =
            |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
        let kept: (String, Option<String>, String, i64) = db
            .query_row(
                "SELECT title, collection, tags, details_version FROM projects",
                [],
                read,
            )
            .unwrap();
        assert_eq!(kept, ("Old".to_owned(), None, "[]".to_owned(), 1));
    }

    #[test]
    fn a_failed_migration_leaves_nothing_behind() {
        let mut db = Connection::open_in_memory().unwrap();
        let broken = ("001", "CREATE TABLE a (x); CREATE TABLE a (x);");
        assert!(migrate(&mut db, &[broken]).is_err());
        migrate(&mut db, &[("001", "CREATE TABLE a (x);")]).unwrap();
    }
}
