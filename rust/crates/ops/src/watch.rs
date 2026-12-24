//! New models in a folder that the user picked, such as the one for downloads. Studio brings them in
//! without being asked. The files themselves stay where they are.

use crate::refuse;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use studio_core::{Changes, Error, Store};
use studio_import::{Format, is_sliced, queue_import};
use studio_mesh::Unit;

const WATCHED: &str = "import.watch";

/// How large a file is, and when it was changed last, in milliseconds since 1970.
type Looks = (u64, u128);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Watched {
    folder: PathBuf,
    /// What was there before, or was taken already.
    known: BTreeMap<String, Looks>,
}

/// The models in a folder, by their names.
fn models(folder: &Path) -> Result<BTreeMap<String, Looks>, Error> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder)?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        // Programs keep unfinished files under names like these.
        let hidden = name.starts_with(['.', '~']);
        if hidden || Format::of(&name).is_none() || is_sliced(&name) {
            continue;
        }
        // It may be gone already.
        let Ok(known) = entry.metadata() else {
            continue;
        };
        let changed = known.modified().ok();
        let changed = changed.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        if known.is_file() {
            let changed = changed.map_or(0, |time| time.as_millis());
            found.insert(name, (known.len(), changed));
        }
    }
    Ok(found)
}

fn read(store: &Store) -> Result<Option<Watched>, Error> {
    Ok(store.setting::<Option<Watched>>(WATCHED)?.flatten())
}

/// The folder that Studio looks in, if the user wants that.
pub fn watched_folder(store: &Store) -> Result<Option<PathBuf>, Error> {
    Ok(read(store)?.map(|watched| watched.folder))
}

/// Looks in this folder from now on, or in none. What's there already isn't new.
pub fn watch_folder(changes: &Changes<'_>, folder: Option<&Path>) -> Result<(), Error> {
    let watched = folder
        .map(|folder| {
            if folder.to_str().is_none() {
                return Err(refuse("That folder has a name that Studio can't use."));
            }
            Ok(Watched {
                folder: folder.to_owned(),
                known: models(folder)?,
            })
        })
        .transpose()?;
    changes.save_setting(WATCHED, &watched)
}

/// What came of a look.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Taken {
    /// How many files are being imported now.
    pub files: usize,
    /// Those that can't be, each with why.
    pub refused: Vec<String>,
}

/// Remembers what was there the last time, because a file that's still being written changes from one
/// look to the next.
#[derive(Debug, Default)]
pub struct Watcher {
    waiting: BTreeMap<String, Looks>,
}

impl Watcher {
    /// Imports what's new and complete. A folder that isn't there has nothing new.
    pub fn take_new(
        &mut self,
        store: &Store,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<Taken, Error> {
        let mut taken = Taken::default();
        let Some(mut watched) = read(store)? else {
            return Ok(taken);
        };
        let Ok(now) = models(&watched.folder) else {
            return Ok(taken);
        };
        let before = std::mem::take(&mut self.waiting);
        for (name, looks) in &now {
            if watched.known.get(name) == Some(looks) {
                continue;
            }
            if before.get(name) != Some(looks) || looks.0 == 0 {
                self.waiting.insert(name.clone(), *looks);
                continue;
            }
            check()?;
            // Another program may still have it. Then it's tried again the next time.
            let Ok(mut file) = File::open(watched.folder.join(name)) else {
                self.waiting.insert(name.clone(), *looks);
                continue;
            };
            match queue_import(store, &mut file, name, Unit::Millimetre, None, None) {
                Ok(_) => taken.files += 1,
                // If it's too large, for example, trying again doesn't help.
                Err(error) => taken.refused.push(format!("{name}: {error}")),
            }
            watched.known.insert(name.clone(), *looks);
            save(store, &watched)?;
        }
        // One that's gone can come back later, and is new then.
        if watched.known.keys().any(|name| !now.contains_key(name)) {
            watched.known.retain(|name, _| now.contains_key(name));
            save(store, &watched)?;
        }
        Ok(taken)
    }
}

/// Unless the user picked another folder in the meantime.
fn save(store: &Store, watched: &Watched) -> Result<(), Error> {
    store.save(|changes| {
        let now = changes.setting::<Option<Watched>>(WATCHED)?.flatten();
        if now.is_some_and(|now| now.folder == watched.folder) {
            changes.save_setting(WATCHED, &Some(watched))?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::{fine, library};
    use studio_core::Job;
    use studio_import::{IMPORT, import_request};

    fn write(folder: &Path, name: &str, text: &str) {
        fs::write(folder.join(name), text).unwrap();
    }

    fn names(store: &Store) -> Vec<String> {
        let jobs = store.jobs(IMPORT).unwrap();
        let name = |job: &Job| import_request(store, job).unwrap().file_name;
        jobs.iter().map(name).collect()
    }

    #[test]
    fn only_what_is_new_and_complete_is_taken() {
        let (_folder, store) = library();
        let downloads = tempfile::tempdir().unwrap();
        let there = downloads.path();
        let mut watcher = Watcher::default();
        let mut look = || watcher.take_new(&store, &fine).unwrap().files;
        assert_eq!(look(), 0);
        write(there, "old.stl", "solid old");
        store.save(|c| watch_folder(c, Some(there))).unwrap();
        assert_eq!(watched_folder(&store).unwrap().as_deref(), Some(there));
        for _ in 0..3 {
            assert_eq!(look(), 0);
        }
        // It's still being written, so it isn't taken before it stays the same.
        write(there, "lamp.stl", "solid");
        assert_eq!(look(), 0);
        write(there, "lamp.stl", "solid lamp");
        assert_eq!(look(), 0);
        assert_eq!(look(), 1);
        assert_eq!((look(), look()), (0, 0));
        assert_eq!(names(&store), ["lamp.stl"]);
        assert!(there.join("lamp.stl").exists());

        // These aren't models, or not finished.
        for name in [
            "holiday.jpg",
            "lamp.gcode.3mf",
            "lamp.stl.crdownload",
            ".hidden.stl",
            "~lamp.step",
        ] {
            write(there, name, "something");
        }
        write(there, "empty.stl", "");
        fs::create_dir(there.join("folder.stl")).unwrap();
        for _ in 0..3 {
            assert_eq!(look(), 0);
        }
        // Two at once, and one that came back changed.
        for name in ["Größe.3mf", "box.STEP", "lamp.stl"] {
            write(there, name, "something else");
        }
        assert_eq!((look(), look(), look()), (0, 3, 0));
        assert_eq!(names(&store).len(), 4);

        // What came while Studio was closed is new as well.
        fs::remove_file(there.join("lamp.stl")).unwrap();
        look();
        write(there, "lamp.stl", "something else");
        let mut later = Watcher::default();
        let mut look = || later.take_new(&store, &fine).unwrap().files;
        assert_eq!((look(), look()), (0, 1));

        // The folder isn't there for a while.
        let away = there.with_extension("away");
        fs::rename(there, &away).unwrap();
        assert_eq!((look(), look()), (0, 0));
        fs::rename(&away, there).unwrap();
        assert_eq!((look(), look()), (0, 0));
        // One that's too large is refused once, with the reason.
        let large = File::create(there.join("large.step")).unwrap();
        large.set_len(1024 * 1024 * 1024).unwrap();
        drop(large);
        let mut last = || later.take_new(&store, &fine).unwrap();
        assert_eq!(last(), Taken::default());
        let refused = last();
        assert_eq!((refused.files, refused.refused.len()), (0, 1));
        assert!(refused.refused[0].starts_with("large.step: The file is too large."));
        assert_eq!(last(), Taken::default());
        fs::remove_file(there.join("large.step")).unwrap();

        write(there, "last.glb", "something");
        store.save(|c| watch_folder(c, None)).unwrap();
        let mut look = || later.take_new(&store, &fine).unwrap().files;
        assert_eq!((look(), look()), (0, 0));
        assert_eq!(watched_folder(&store).unwrap(), None);
    }
}
