//! Taking a whole library to another folder, such as on another drive.
//!
//! The files are copied while the library is in use. They never change, so in the end, when nobody
//! uses it, only what's new is left to copy. The library that was there stays as it is.

use crate::{
    Error, Store, assets, create_private_dir,
    replace::{BESIDE, DATABASE, FILES, NEW, OLD, beside, remove_file},
};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

/// What's still on its way has this at the end of its name.
const ON_ITS_WAY: &str = ".moving";

/// Whether there's a library in this folder.
pub fn is_library(folder: &Path) -> bool {
    folder.join(DATABASE).is_file()
}

fn on_its_way(to: &Path) -> Result<PathBuf, Error> {
    let name = to.file_name().ok_or(Error::NotFound("folder"))?;
    let mut name = name.to_owned();
    name.push(ON_ITS_WAY);
    Ok(to.with_file_name(name))
}

impl Store {
    /// Copies the stored files for a library that's going to be at `to`. Those that were copied
    /// before are left as they are. If it's stopped, nothing stays there.
    pub fn copy_files(
        &self,
        to: &Path,
        progress: &dyn Fn(u64, u64),
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let folder = on_its_way(to)?;
        let copied = self.copy_missing(&folder, progress, check);
        if copied.is_err() {
            let _ = fs::remove_dir_all(&folder);
        }
        copied
    }

    fn copy_missing(
        &self,
        folder: &Path,
        progress: &dyn Fn(u64, u64),
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<(), Error> {
        create_private_dir(&folder.join(FILES))?;
        let (files, _kept) = self.kept_files(&*self.db()?)?;
        let (mut done, all) = (0, files.iter().map(|(_, size)| size).sum());
        for (sha256, size) in files {
            check()?;
            let path = assets::blob(folder, &sha256);
            let there = fs::metadata(&path).is_ok_and(|known| known.len() == size);
            if !there {
                create_private_dir(path.parent().expect("stored files are in a subfolder"))?;
                // It gets its name once it's complete.
                let half = path.with_extension("half");
                let mut file = File::create(&half)?;
                let found = assets::copy_hashing(&mut self.open_file(&sha256, size)?, &mut file)?;
                if found != (sha256, size) {
                    return Err(Error::Damaged);
                }
                file.sync_all()?;
                drop(file);
                assets::rename(&half, &path)?;
            }
            done += size;
            progress(done, all);
        }
        Ok(())
    }
}

/// Moves the library at `from` to `to`, after [`Store::copy_files`]. Nobody may use it any more.
/// The one at `from` stays.
pub fn finish_move(from: &Path, to: &Path) -> Result<(), Error> {
    let store = Store::open(from)?;
    if to.starts_with(store.root()) || to.exists() && !is_empty(to)? {
        return Err(Error::Invalid("The library can't be put there."));
    }
    let folder = on_its_way(to)?;
    store.copy_missing(&folder, &|_, _| {}, &|| Ok(()))?;
    let database = folder.join(DATABASE);
    // From an attempt that was interrupted.
    remove_file(&database)?;
    for ending in BESIDE {
        remove_file(&beside(&database, ending))?;
    }
    store.copy_database(&database)?;
    drop(store);
    File::options().write(true).open(&database)?.sync_all()?;
    Store::open(&folder)?.check_all()?;
    if to.exists() {
        fs::remove_dir(to)?;
    }
    assets::rename(&folder, to)?;
    Ok(assets::sync_names(to)?)
}

fn is_empty(folder: &Path) -> Result<bool, Error> {
    Ok(fs::read_dir(folder)?.next().is_none())
}

/// Deletes a library that isn't used any more, and nothing else that's in its folder.
pub fn delete_library(folder: &Path) -> Result<(), Error> {
    if !is_library(folder) {
        return Err(Error::NotFound("library"));
    }
    // This fails if it's open somewhere.
    drop(Store::open(folder)?);
    let gone = |result: std::io::Result<()>| match result {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
    for part in [FILES, "incoming", "work", NEW, OLD] {
        gone(fs::remove_dir_all(folder.join(part)))?;
    }
    let database = folder.join(DATABASE);
    for ending in BESIDE {
        remove_file(&beside(&database, ending))?;
    }
    remove_file(&folder.join("studio.lock"))?;
    // Last, so that it still counts as a library if this is interrupted.
    remove_file(&database)?;
    // There can be something else in there.
    let _ = fs::remove_dir(folder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn fine() -> Result<(), Error> {
        Ok(())
    }

    fn add(store: &Store, text: &str) {
        let staged = store.stage(&mut text.as_bytes(), "a.stl", "mesh").unwrap();
        store.save(|c| c.add_asset(&staged)).unwrap();
    }

    fn texts(folder: &Path) -> Vec<String> {
        let store = Store::open(folder).unwrap();
        let ids = 1..=store.files().unwrap().len() as i64;
        let read = |id| store.read_asset(crate::AssetId(id)).unwrap();
        ids.map(|id| String::from_utf8(read(id)).unwrap()).collect()
    }

    #[test]
    fn a_library_moves_while_it_is_in_use() {
        let place = tempfile::tempdir().unwrap();
        let (from, to) = (place.path().join("from"), place.path().join("to"));
        let store = Store::open(&from).unwrap();
        add(&store, "one");
        add(&store, "two");
        let steps = Cell::new(0);
        let progress = |done, all| {
            assert!(done <= all && all == 6);
            steps.set(steps.get() + 1);
        };
        store.copy_files(&to, &progress, &fine).unwrap();
        assert_eq!(steps.get(), 2);
        assert!(!to.exists());
        // It goes on being used, so it can't be moved yet.
        add(&store, "three");
        assert!(matches!(finish_move(&from, &to), Err(Error::InUse)));
        drop(store);
        // An empty folder isn't in the way, and neither is what an earlier attempt left.
        fs::create_dir(&to).unwrap();
        fs::write(place.path().join("to.moving").join(DATABASE), "half").unwrap();
        finish_move(&from, &to).unwrap();
        assert_eq!(texts(&to), ["one", "two", "three"]);
        assert_eq!(texts(&from), ["one", "two", "three"]);
        assert_eq!(fs::read_dir(place.path()).unwrap().count(), 2);

        // Then the old one can go, but only that.
        let other = from.join("holiday.jpg");
        fs::write(&other, "mine").unwrap();
        delete_library(&from).unwrap();
        assert!(!is_library(&from) && other.exists());
        assert_eq!(fs::read_dir(&from).unwrap().count(), 1);
        assert!(delete_library(&from).is_err());
        let store = Store::open(&to).unwrap();
        assert!(matches!(delete_library(&to), Err(Error::InUse)));
        drop(store);
        delete_library(&to).unwrap();
        assert!(!to.exists());
    }

    #[test]
    fn a_move_that_fails_changes_nothing() {
        let place = tempfile::tempdir().unwrap();
        let (from, to) = (place.path().join("from"), place.path().join("to"));
        let store = Store::open(&from).unwrap();
        add(&store, "one");
        let stop = || Err(Error::Cancelled);
        assert!(store.copy_files(&to, &|_, _| {}, &stop).is_err());
        assert_eq!(fs::read_dir(place.path()).unwrap().count(), 1);
        // A file that isn't what it was doesn't go along.
        let (sha256, _) = store.files().unwrap().remove(0);
        let file = assets::blob(store.root(), &sha256);
        fs::write(&file, "eno").unwrap();
        let wrong = store.copy_files(&to, &|_, _| {}, &fine);
        assert!(matches!(wrong, Err(Error::Damaged)));
        drop(store);
        assert!(matches!(finish_move(&from, &to), Err(Error::Damaged)));
        assert!(!to.exists());
        fs::write(&file, "one").unwrap();
        // It can't go where something else is, or into itself.
        fs::create_dir(&to).unwrap();
        fs::write(to.join("holiday.jpg"), "mine").unwrap();
        assert!(finish_move(&from, &to).is_err());
        assert!(finish_move(&from, &from.canonicalize().unwrap().join("in")).is_err());
        assert_eq!(texts(&from), ["one"]);
        assert_eq!(fs::read(to.join("holiday.jpg")).unwrap(), b"mine");
    }
}
