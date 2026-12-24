//! Stored files that nothing uses. They're left when something is stopped after its files were
//! stored, such as an import.

use crate::{Error, Store, replace};
use rusqlite::Connection;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

/// Files that were stored but don't belong to anything yet, and how often each is waited for.
pub(crate) type Held = Arc<Mutex<BTreeMap<String, usize>>>;

/// Keeps such a file. It looks as if nothing used it, but soon something will.
#[derive(Debug)]
pub(crate) struct Hold {
    held: Held,
    sha256: String,
}

impl Hold {
    pub fn new(held: &Held, sha256: &str) -> Arc<Self> {
        let mut all = held.lock().unwrap_or_else(PoisonError::into_inner);
        *all.entry(sha256.to_owned()).or_default() += 1;
        Arc::new(Self {
            held: held.clone(),
            sha256: sha256.to_owned(),
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut all = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = all.get_mut(&self.sha256) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.sha256);
            }
        }
    }
}

/// Files that somebody is reading. They stay as long as this is there, even if nothing uses them any
/// more. After that, [`Store::delete_unused`] finds them.
#[derive(Debug)]
pub struct Kept {
    _holds: Vec<Arc<Hold>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Amount {
    pub files: usize,
    pub bytes: u64,
}

impl Store {
    /// Fingerprint and size of every stored file, and what keeps them.
    pub(crate) fn kept_files(&self, db: &Connection) -> Result<(Vec<(String, u64)>, Kept), Error> {
        // Nothing is deleted while somebody has the database.
        let files = replace::files(db)?;
        let holds = files
            .iter()
            .map(|(sha256, _)| Hold::new(&self.held, sha256));
        let kept = Kept {
            _holds: holds.collect(),
        };
        Ok((files, kept))
    }

    /// What [`Store::delete_unused`] would delete.
    pub fn unused(&self) -> Result<Amount, Error> {
        let used = self.files()?.into_iter().map(|(sha256, _)| sha256);
        let found = self.find_unused(&used.collect())?;
        Ok(Amount {
            files: found.len(),
            bytes: found.iter().map(|(_, size)| size).sum(),
        })
    }

    /// Deletes the files that nothing uses, and says how much that was.
    pub fn delete_unused(&self) -> Result<Amount, Error> {
        // First the database and then this, as when a change stores a file. Until both are free
        // again, no file is stored and none comes into use.
        let db = self.db()?;
        let _turn = self
            .publishing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let used = db
            .prepare("SELECT DISTINCT sha256 FROM assets")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let mut gone = Amount::default();
        for (path, size) in self.find_unused(&used)? {
            // One that's open somewhere can wait until next time.
            if fs::remove_file(path).is_ok() {
                gone.files += 1;
                gone.bytes += size;
            }
        }
        Ok(gone)
    }

    fn find_unused(&self, used: &HashSet<String>) -> Result<Vec<(PathBuf, u64)>, Error> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let digits = |text: &str| {
            let digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
            text.bytes().all(digit)
        };
        let mut found = Vec::new();
        for folder in fs::read_dir(self.root.join("assets"))? {
            let folder = folder?;
            let start = folder.file_name().to_string_lossy().into_owned();
            // Only what this app names itself. Systems put files of their own in folders.
            if start.len() != 2 || !digits(&start) || !folder.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(folder.path())? {
                let file = file?;
                let rest = file.file_name().to_string_lossy().into_owned();
                if rest.len() != 62 || !digits(&rest) || !file.file_type()?.is_file() {
                    continue;
                }
                let sha256 = start.clone() + &rest;
                if !used.contains(&sha256) && !held.contains_key(&sha256) {
                    found.push((file.path(), file.metadata()?.len()));
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_nothing_uses_is_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let stage = |text: &str| {
            let bytes = &mut text.as_bytes();
            store.stage(bytes, "a.stl", "mesh").unwrap()
        };
        let unused = |files, bytes| Amount { files, bytes };
        let kept = store.save(|c| c.add_asset(&stage("kept"))).unwrap();
        // The same content twice, and only one of them is waited for in the end.
        let (first, second) = (stage("waiting"), stage("waiting"));
        drop(stage("dropped"));
        let copy = first.clone();
        drop((first, second));
        assert_eq!(store.unused().unwrap(), unused(1, 7));
        // Something else in that folder isn't Studio's business.
        let odd = folder.path().join("assets").join("desktop.ini");
        fs::write(&odd, "odd").unwrap();
        fs::write(folder.path().join("assets").join("ab"), "odd").unwrap();

        assert_eq!(store.delete_unused().unwrap(), unused(1, 7));
        assert_eq!(store.unused().unwrap(), unused(0, 0));
        assert!(odd.exists());
        // What was waited for can still be used.
        let late = store.save(|c| c.add_asset(&copy)).unwrap();
        drop(copy);
        assert_eq!(store.delete_unused().unwrap(), unused(0, 0));
        assert_eq!(store.read_asset(late).unwrap(), b"waiting");
        assert_eq!(store.read_asset(kept).unwrap(), b"kept");
        // A change that fails leaves its file behind.
        let failed: Result<(), Error> = store.save(|c| {
            c.add_asset(&stage("failed"))?;
            Err(Error::Cancelled)
        });
        assert!(failed.is_err());
        assert_eq!(store.delete_unused().unwrap(), unused(1, 6));
    }

    #[test]
    fn files_stay_while_somebody_reads_them() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let staged = store.stage(&mut &b"lamp"[..], "a.stl", "mesh").unwrap();
        let file = store.save(|c| c.add_asset(&staged)).unwrap();
        drop(staged);
        let copied = store.copy_database(&folder.path().join("copy")).unwrap();
        store.save(|c| c.delete_asset(file)).unwrap();
        assert_eq!(store.delete_unused().unwrap(), Amount::default());
        let [(sha256, size)] = &copied.files[..] else {
            panic!("{copied:?}")
        };
        store.open_file(sha256, *size).unwrap();
        drop(copied);
        assert_eq!(store.delete_unused().unwrap().files, 1);
    }

    /// Whatever happens at the same time, a file that comes into use stays.
    #[test]
    fn nothing_that_comes_into_use_is_lost() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        std::thread::scope(|scope| {
            let storing = scope.spawn(|| {
                for number in 0..60 {
                    // Some are the same as before, and may have been left behind.
                    let text = format!("file {}", number % 20);
                    let staged = store.stage(&mut text.as_bytes(), "a.stl", "mesh").unwrap();
                    if number % 3 == 0 {
                        let file = store.save(|c| c.add_asset(&staged)).unwrap();
                        assert_eq!(store.read_asset(file).unwrap(), text.as_bytes());
                    }
                }
            });
            while !storing.is_finished() {
                store.delete_unused().unwrap();
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        });
        store.delete_unused().unwrap();
        for (sha256, size) in store.files().unwrap() {
            store.open_file(&sha256, size).unwrap();
        }
    }
}
