//! Putting another library in the place of this one, such as one from a backup.
//!
//! The new one is made next to it and checked first. Nothing is exchanged while Studio uses the
//! library. That happens the next time it opens, in steps that can each be done again, so it doesn't
//! matter if the computer goes off in between. The old library is kept.

use crate::{Error, Store, assets, create_private_dir, jobs, unused::Kept};
use rusqlite::Connection;
use std::{
    fs::{self, File},
    io::{Read, Write as _},
    path::{Path, PathBuf},
};

pub(crate) const NEW: &str = "new-library";
pub(crate) const OLD: &str = "old-libraries";
/// In a new library that's complete. It says what the old one will be called.
const READY: &str = "ready";
/// In a new library that was an old one before. It says what that was called.
const WAS: &str = "was";
pub(crate) const DATABASE: &str = "studio.sqlite3";
pub(crate) const FILES: &str = "assets";
/// What SQLite keeps next to a database.
pub(crate) const BESIDE: [&str; 3] = ["-wal", "-shm", "-journal"];
const RESTORED: &str = "This library was restored from a backup, so it didn't go on.";

/// A library that isn't used any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldLibrary {
    /// When it was replaced, such as `2026-12-24 10.20.30`.
    pub name: String,
    pub bytes: u64,
}

/// A library that's still being put together. Unless it's finished, nothing is left of it.
pub struct NewLibrary {
    folder: PathBuf,
    /// What the library that it replaces will be called.
    old_name: String,
    finished: bool,
}

impl Drop for NewLibrary {
    fn drop(&mut self) {
        if !self.finished {
            let _ = put_back(&self.folder);
        }
    }
}

/// Gets rid of a new library that isn't wanted. One that was an old library is that again.
fn put_back(new: &Path) -> Result<(), Error> {
    let was = fs::read_to_string(new.join(WAS)).ok();
    if let Some(name) = was.filter(|name| is_name(name)) {
        let old = new.with_file_name(OLD).join(name);
        if !old.exists() {
            for extra in [READY, WAS] {
                remove_file(&new.join(extra))?;
            }
            return Ok(assets::rename(new, &old)?);
        }
    }
    Ok(fs::remove_dir_all(new)?)
}

pub(crate) fn remove_file(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Whether this can be the name of an old library. It's only ever a date.
fn is_name(text: &str) -> bool {
    let plain = |c: char| c.is_ascii_digit() || "-. ".contains(c);
    (10..=40).contains(&text.len())
        && text.chars().all(plain)
        && text.starts_with(|c: char| c.is_ascii_digit())
        && text.ends_with(|c: char| c.is_ascii_digit())
}

pub(crate) fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(ending);
    path.with_file_name(name)
}

/// Finishes an exchange that was prepared, or that was interrupted. Only call this while nobody uses
/// the library.
pub(crate) fn exchange(root: &Path) -> Result<(), Error> {
    let new = root.join(NEW);
    if !new.exists() {
        return Ok(());
    }
    let name = fs::read_to_string(new.join(READY)).ok();
    let Some(name) = name.filter(|name| is_name(name)) else {
        return put_back(&new);
    };
    let old = root.join(OLD).join(name);
    create_private_dir(&old)?;
    // Whatever isn't in the new library any more is in its place already.
    for part in [FILES, DATABASE] {
        let (from, to) = (new.join(part), root.join(part));
        if !from.exists() {
            continue;
        }
        // What's beside the old database has to go first. The new one must never see it.
        let mut moving: Vec<_> = BESIDE.map(|ending| beside(&to, ending)).to_vec();
        moving.push(to.clone());
        for path in moving {
            if path.exists() {
                assets::rename(&path, &old.join(path.file_name().unwrap_or_default()))?;
            }
        }
        assets::rename(&from, &to)?;
        assets::sync_names(&to)?;
    }
    fs::remove_dir_all(&new)?;
    Ok(())
}

impl NewLibrary {
    /// Makes room for a new library. `make` makes its folder.
    fn begin(store: &Store, make: impl FnOnce(&Path) -> Result<(), Error>) -> Result<Self, Error> {
        let folder = store.root.join(NEW);
        if store.is_new_library_ready() {
            // It isn't wanted any more.
            put_back(&folder)?;
        }
        if folder.exists() {
            let text = "Another library is being put together already.";
            return Err(Error::Job(text.to_owned()));
        }
        let old_name = store.db()?.query_row(
            "SELECT strftime('%Y-%m-%d %H.%M.%f', 'now', 'localtime')",
            [],
            |row| row.get(0),
        )?;
        make(&folder)?;
        // Not before this: whoever drops it deletes the folder.
        Ok(Self {
            folder,
            old_name,
            finished: false,
        })
    }

    /// Takes in the database. It has to have this size and fingerprint.
    pub fn add_database(
        &self,
        sha256: &str,
        size: u64,
        source: &mut dyn Read,
    ) -> Result<(), Error> {
        self.write(&self.folder.join(DATABASE), sha256, size, source)
    }

    /// Takes in a stored file.
    pub fn add_file(&self, sha256: &str, size: u64, source: &mut dyn Read) -> Result<(), Error> {
        let plain = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if sha256.len() != 64 || !sha256.bytes().all(plain) {
            return Err(Error::Damaged);
        }
        let path = assets::blob(&self.folder, sha256);
        create_private_dir(path.parent().expect("stored files are in a subfolder"))?;
        self.write(&path, sha256, size, source)
    }

    fn write(
        &self,
        path: &Path,
        sha256: &str,
        size: u64,
        source: &mut dyn Read,
    ) -> Result<(), Error> {
        let mut file = File::create_new(path)?;
        let found = assets::copy_hashing(&mut source.take(size + 1), &mut file)?;
        if found != (sha256.to_owned(), size) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(Error::Damaged);
        }
        Ok(file.sync_all()?)
    }

    /// Checks that it's complete. Then it takes its place the next time Studio opens. `prepare` can
    /// still change it, for what shouldn't go on as if nothing had happened.
    pub fn finish(
        mut self,
        prepare: impl FnOnce(&Store) -> Result<(), Error>,
    ) -> Result<(), Error> {
        {
            let store = Store::open(&self.folder)?;
            store.check_all()?;
            store.save(|changes| jobs::cancel_all(changes, RESTORED))?;
            prepare(&store)?;
        }
        let database = self.folder.join(DATABASE);
        if BESIDE
            .iter()
            .any(|ending| beside(&database, ending).exists())
        {
            // Some of it isn't in the database itself yet.
            return Err(Error::Damaged);
        }
        let ready = self.folder.join(READY);
        let mut file = File::create_new(&ready)?;
        file.write_all(self.old_name.as_bytes())?;
        file.sync_all()?;
        assets::sync_names(&ready)?;
        self.finished = true;
        Ok(())
    }
}

/// What belongs to a copy of the database.
#[derive(Debug)]
pub struct Copied {
    /// Fingerprint and size of every stored file, each once. None is deleted as long as this is there.
    pub files: Vec<(String, u64)>,
    pub projects: u64,
    /// When the copy was made, such as `2026-12-24T10:20:30Z`.
    pub now: String,
    pub(crate) _kept: Kept,
}

pub(crate) fn files(db: &Connection) -> Result<Vec<(String, u64)>, Error> {
    let mut query = db.prepare("SELECT DISTINCT sha256, size FROM assets ORDER BY sha256")?;
    let files = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(files.collect::<Result<_, _>>()?)
}

/// How large everything in a folder is.
fn size_of(folder: &Path) -> Result<u64, Error> {
    let mut size = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let known = entry.metadata()?;
        size += if known.is_dir() {
            size_of(&entry.path())?
        } else {
            known.len()
        };
    }
    Ok(size)
}

impl Store {
    /// Starts a library that will replace this one. One that was ready before isn't wanted then.
    pub fn new_library(&self) -> Result<NewLibrary, Error> {
        NewLibrary::begin(self, create_private_dir)
    }

    /// Whether another library takes the place of this one the next time Studio opens.
    pub fn is_new_library_ready(&self) -> bool {
        self.root.join(NEW).join(READY).exists()
    }

    /// The libraries that were replaced, newest first.
    pub fn old_libraries(&self) -> Result<Vec<OldLibrary>, Error> {
        let folder = self.root.join(OLD);
        if !folder.exists() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().into_string().unwrap_or_default();
            if is_name(&name) && entry.file_type()?.is_dir() {
                let bytes = size_of(&entry.path())?;
                found.push(OldLibrary { name, bytes });
            }
        }
        found.sort_by(|a, b| b.name.cmp(&a.name));
        Ok(found)
    }

    fn old_library(&self, name: &str) -> Result<PathBuf, Error> {
        let folder = self.root.join(OLD).join(name);
        let good = is_name(name) && folder.is_dir();
        good.then_some(folder).ok_or(Error::NotFound("library"))
    }

    pub fn delete_old_library(&self, name: &str) -> Result<(), Error> {
        Ok(fs::remove_dir_all(self.old_library(name)?)?)
    }

    /// Uses an old library again, from the next time Studio opens. See [`NewLibrary::finish`].
    pub fn go_back_to(
        &self,
        name: &str,
        prepare: impl FnOnce(&Store) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let new = NewLibrary::begin(self, |folder| {
            // One that was ready before may have been this one.
            let old = self.old_library(name)?;
            fs::write(old.join(WAS), name)?;
            Ok(assets::rename(&old, folder)?)
        })?;
        new.finish(prepare)
    }

    /// Whether the database is sound and every file is there, with the right size.
    pub(crate) fn check_all(&self) -> Result<(), Error> {
        let db = self.db()?;
        let sound: String = db.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
        let strays = db
            .prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_some();
        drop(db);
        if sound != "ok" || strays {
            return Err(Error::Damaged);
        }
        for (sha256, size) in self.files()? {
            assets::open_blob(&assets::blob(&self.root, &sha256), size)?;
        }
        Ok(())
    }

    /// Fingerprint and size of every stored file, each once.
    pub fn files(&self) -> Result<Vec<(String, u64)>, Error> {
        files(&*self.db()?)
    }

    /// Opens a stored file to read it piece by piece. Whoever reads it has to check its fingerprint.
    pub fn open_file(&self, sha256: &str, size: u64) -> Result<File, Error> {
        assets::open_blob(&assets::blob(&self.root, sha256), size)
    }

    /// Writes the database as it is now to a new file, and says what belongs to it. Stored files
    /// never change, so with them it's a whole library.
    pub fn copy_database(&self, to: &Path) -> Result<Copied, Error> {
        let to = to.to_str().ok_or(Error::Invalid(
            "That folder has a name that Studio can't use.",
        ))?;
        // Nothing can change in between, because nobody else gets the database until this ends.
        let db = self.db()?;
        db.execute("VACUUM INTO ?1", [to])?;
        let (projects, now) = db.query_row(
            "SELECT count(*), strftime('%Y-%m-%dT%H:%M:%SZ', 'now') FROM projects",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let (files, kept) = self.kept_files(&db)?;
        Ok(Copied {
            files,
            projects,
            now,
            _kept: kept,
        })
    }

    /// Where the library is.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};

    fn library(folder: &Path, setting: &str, file: &[u8]) -> Store {
        let store = Store::open(folder).unwrap();
        let staged = store.stage(&mut &*file, "a.stl", "original").unwrap();
        store
            .save(|c| {
                c.add_asset(&staged)?;
                c.save_setting("name", &setting)
            })
            .unwrap();
        store
    }

    fn name(store: &Store) -> String {
        store.setting("name").unwrap().unwrap()
    }

    fn fingerprint(bytes: &[u8]) -> String {
        crate::hex(&Sha256::digest(bytes))
    }

    /// Prepares the library in `other` to replace the one in `store`.
    fn prepare(store: &Store, other: &Store, file: &[u8]) -> Result<(), Error> {
        let copy = tempfile::tempdir().unwrap();
        let path = copy.path().join("copy");
        other.copy_database(&path)?;
        let database = fs::read(path).unwrap();
        let new = store.new_library()?;
        let (sha256, size) = (fingerprint(&database), database.len() as u64);
        new.add_database(&sha256, size, &mut &database[..])?;
        new.add_file(&fingerprint(file), file.len() as u64, &mut &file[..])?;
        new.finish(|store| store.save(|c| c.save_setting("checked", &true)))
    }

    #[test]
    fn a_new_library_takes_its_place_when_studio_opens() {
        let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let store = library(mine.path(), "mine", b"one");
        let new = library(other.path(), "other", b"two");
        store
            .save(|c| c.queue_job("import", &serde_json::json!({})))
            .unwrap();
        new.save(|c| c.queue_job("import", &serde_json::json!({})))
            .unwrap();
        prepare(&store, &new, b"two").unwrap();
        // Nothing happens to the library that's in use.
        assert!(store.is_new_library_ready());
        assert_eq!(name(&store), "mine");
        assert!(store.old_libraries().unwrap().is_empty());
        drop(store);

        let store = Store::open(mine.path()).unwrap();
        assert_eq!(name(&store), "other");
        assert_eq!(store.setting::<bool>("checked").unwrap(), Some(true));
        assert_eq!(store.read_asset(crate::AssetId(1)).unwrap(), b"two");
        assert!(!store.is_new_library_ready());
        // What was waiting there doesn't start by itself.
        let job = store.recent_jobs(1).unwrap().remove(0);
        assert_eq!(job.state, crate::JobState::Cancelled);
        assert!(job.error.unwrap().contains("restored from a backup"));

        // There's a way back, and what was waiting then doesn't start either.
        let old = store.old_libraries().unwrap();
        assert_eq!(old.len(), 1);
        assert!(old[0].bytes > 1000);
        store.go_back_to(&old[0].name, |_| Ok(())).unwrap();
        assert!(store.old_libraries().unwrap().is_empty());
        drop(store);
        let store = Store::open(mine.path()).unwrap();
        assert_eq!(name(&store), "mine");
        assert_eq!(store.read_asset(crate::AssetId(1)).unwrap(), b"one");
        let job = store.recent_jobs(1).unwrap().remove(0);
        assert_eq!(job.state, crate::JobState::Cancelled);
        let old = store.old_libraries().unwrap();
        store.delete_old_library(&old[0].name).unwrap();
        assert!(store.old_libraries().unwrap().is_empty());
        for bad in ["", "..", "../assets", "2026-12-24/..", "nothing.here"] {
            assert!(store.delete_old_library(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn one_that_is_not_complete_changes_nothing() {
        let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let store = library(mine.path(), "mine", b"one");
        let new = library(other.path(), "other", b"two");
        let nothing_left = |store: &Store| {
            assert!(!store.is_new_library_ready());
            assert!(!mine.path().join(NEW).exists());
        };
        // Another file than the database says, or one that isn't what it should be.
        assert!(matches!(
            prepare(&store, &new, b"three"),
            Err(Error::Damaged)
        ));
        nothing_left(&store);
        let library = store.new_library().unwrap();
        let wrong = library.add_file(&fingerprint(b"two"), 3, &mut &b"twa"[..]);
        assert!(matches!(wrong, Err(Error::Damaged)));
        for (sha256, size) in [(fingerprint(b"two"), 2), ("../../x".to_owned(), 3)] {
            let wrong = library.add_file(&sha256, size, &mut &b"two"[..]);
            assert!(matches!(wrong, Err(Error::Damaged)));
        }
        // Only one at a time.
        assert!(store.new_library().is_err());
        let odd = library.add_database(&fingerprint(b"odd"), 3, &mut &b"odd"[..]);
        odd.unwrap();
        assert!(library.finish(|_| Ok(())).is_err());
        nothing_left(&store);

        // The computer went off in the middle of it.
        let half = store.new_library().unwrap();
        std::mem::forget(half);
        drop(store);
        let store = Store::open(mine.path()).unwrap();
        assert_eq!(name(&store), "mine");
        nothing_left(&store);

        // Something else is wanted instead.
        prepare(&store, &new, b"two").unwrap();
        drop(store.new_library().unwrap());
        nothing_left(&store);
    }

    #[test]
    fn an_exchange_that_was_interrupted_goes_on() {
        // The steps in which it happens: which part is moved out, and which is moved in.
        for done in 0..=5 {
            let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let store = library(mine.path(), "mine", b"one");
            let new = library(other.path(), "other", b"two");
            prepare(&store, &new, b"two").unwrap();
            drop(store);
            let root = mine.path();
            let ready = fs::read_to_string(root.join(NEW).join(READY)).unwrap();
            let old = root.join(OLD).join(ready);
            let steps: [&dyn Fn(); 5] = [
                &|| fs::create_dir_all(&old).unwrap(),
                &|| fs::rename(root.join(FILES), old.join(FILES)).unwrap(),
                &|| fs::rename(root.join(NEW).join(FILES), root.join(FILES)).unwrap(),
                &|| fs::rename(root.join(DATABASE), old.join(DATABASE)).unwrap(),
                &|| fs::rename(root.join(NEW).join(DATABASE), root.join(DATABASE)).unwrap(),
            ];
            steps.into_iter().take(done).for_each(|step| step());
            let store = Store::open(root).unwrap();
            assert_eq!(name(&store), "other", "after {done} steps");
            assert_eq!(store.read_asset(crate::AssetId(1)).unwrap(), b"two");
            let old = store.old_libraries().unwrap();
            store.go_back_to(&old[0].name, |_| Ok(())).unwrap();
            drop(store);
            assert_eq!(name(&Store::open(root).unwrap()), "mine");
        }
    }

    #[test]
    fn an_old_library_is_not_lost_if_it_is_not_wanted_after_all() {
        let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let store = library(mine.path(), "mine", b"one");
        let new = library(other.path(), "other", b"two");
        prepare(&store, &new, b"two").unwrap();
        drop(store);
        let store = Store::open(mine.path()).unwrap();
        let old = store.old_libraries().unwrap().remove(0).name;
        // It can't be changed as it should, so nothing happens.
        let failed = store.go_back_to(&old, |_| Err(Error::Cancelled));
        assert!(failed.is_err());
        assert_eq!(store.old_libraries().unwrap()[0].name, old);
        // It was ready, but then the user wants another one.
        store.go_back_to(&old, |_| Ok(())).unwrap();
        prepare(&store, &new, b"two").unwrap();
        assert_eq!(store.old_libraries().unwrap()[0].name, old);
    }
}
