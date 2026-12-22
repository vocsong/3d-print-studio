//! Studio's saved data: files, projects, their revisions, and background jobs.
//!
//! One running app owns a data folder at a time. That is what makes recovery simple: when a
//! folder opens, anything still marked as running belongs to an app that stopped.

mod assets;
mod error;
mod jobs;
mod projects;
mod secrets;

pub use assets::{Asset, MAX_ASSET_BYTES, StagedAsset};
pub use error::Error;
pub use jobs::{Job, JobState, MAX_ATTEMPTS, RunningJob};
pub use projects::{Project, Revision};
pub use secrets::{MemorySecrets, Secret, SecretError, Secrets, SystemSecrets};

use rusqlite::{Connection, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError, atomic::AtomicBool},
};

const MIGRATIONS: &[(&str, &str)] = &[("001_core", include_str!("../migrations/001_core.sql"))];

macro_rules! ids {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub i64);
    )*};
}
ids!(AssetId, ProjectId, JobId);

pub struct Store {
    root: PathBuf,
    db: Mutex<Connection>,
    job_active: AtomicBool,
    // Last, so the folder stays ours until the database has closed.
    _owner: File,
}

/// Changes that are saved together, or not at all.
pub struct Changes<'a>(Transaction<'a>);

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
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "trusted_schema", false)?;
        migrate(&mut db, MIGRATIONS)?;

        let store = Self {
            root,
            db: Mutex::new(db),
            job_active: AtomicBool::new(false),
            _owner: owner,
        };
        store.save(jobs::recover)?;
        Ok(store)
    }

    /// Saves everything `change` does, or nothing if it fails.
    pub fn save<T>(
        &self,
        change: impl FnOnce(&Changes<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut db = self.db();
        let changes = Changes(db.transaction_with_behavior(TransactionBehavior::Immediate)?);
        let value = change(&changes)?;
        changes.0.commit()?;
        Ok(value)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic mid-change rolls its transaction back, so the connection is still good.
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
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
    fn a_failed_migration_leaves_nothing_behind() {
        let mut db = Connection::open_in_memory().unwrap();
        let broken = ("001", "CREATE TABLE a (x); CREATE TABLE a (x);");
        assert!(migrate(&mut db, &[broken]).is_err());
        migrate(&mut db, &[("001", "CREATE TABLE a (x);")]).unwrap();
    }
}
