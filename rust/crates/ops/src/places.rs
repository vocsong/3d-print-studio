//! Where the library is. It can be on another drive, and that's written down in the folder where this
//! system keeps what apps save.

use crate::refuse;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};
use studio_core::{Error, is_library, place_file};

const NOTE: &str = "library-folder.json";
/// What a new folder for it is called.
const NAME: &str = "Vocs 3D Studio";

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct Note {
    library: Option<PathBuf>,
    /// Where it was before that. Those libraries may still be there.
    #[serde(default)]
    before: Vec<PathBuf>,
}

/// What's known about the library before it's opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    There(PathBuf),
    /// Studio was never here. This would be the usual place.
    New(PathBuf),
    /// It should be here, but it isn't. Its drive may not be connected.
    Gone(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Places {
    usual: PathBuf,
    fixed: bool,
}

/// What a library would do in a folder that somebody picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Room {
    /// It can go here.
    Free(PathBuf),
    /// There's one already.
    Library(PathBuf),
}

fn is_empty(folder: &Path) -> bool {
    fs::read_dir(folder).is_ok_and(|mut all| all.next().is_none())
}

/// Finds room for a library in this folder, or in a new one inside it.
pub fn find_room(picked: &Path) -> Result<Room, Error> {
    let inside = picked.join(NAME);
    if let Some(library) = [picked, &inside]
        .into_iter()
        .find(|folder| is_library(folder))
    {
        return Ok(Room::Library(library.to_owned()));
    }
    // The top of a drive has no name of its own, so nothing can be put in its place.
    if picked.file_name().is_some() && is_empty(picked) {
        return Ok(Room::Free(picked.to_owned()));
    }
    if !inside.exists() || is_empty(&inside) {
        return Ok(Room::Free(inside));
    }
    Err(refuse(&format!(
        "There's a folder called {NAME} in there, with something else in it. Pick another one."
    )))
}

impl Places {
    /// `usual` is where the library is until somebody says otherwise.
    pub fn new(usual: PathBuf) -> Self {
        Self {
            usual,
            fixed: false,
        }
    }

    /// Whoever started Studio said where it is, so it can't be changed here.
    pub fn fixed(folder: PathBuf) -> Self {
        Self {
            usual: folder,
            fixed: true,
        }
    }

    /// The folder where this system keeps what apps save.
    pub(crate) fn usual(&self) -> &Path {
        &self.usual
    }

    pub fn is_fixed(&self) -> bool {
        self.fixed
    }

    fn note(&self) -> Note {
        let text = fs::read(self.usual.join(NOTE));
        let note = text
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok());
        note.unwrap_or_default()
    }

    pub fn look(&self) -> Place {
        let library = self.note().library.filter(|_| !self.fixed);
        match library {
            Some(folder) if is_library(&folder) => Place::There(folder),
            Some(folder) => Place::Gone(folder),
            None if self.fixed || is_library(&self.usual) => Place::There(self.usual.clone()),
            None => Place::New(self.usual.clone()),
        }
    }

    /// The library is in this folder from now on.
    pub fn choose(&self, folder: &Path) -> Result<(), Error> {
        let mut note = self.note();
        if let Place::There(now) = self.look()
            && now != folder
        {
            note.before.push(now);
        }
        note.before.retain(|before| before != folder);
        note.library = (folder != self.usual).then(|| folder.to_owned());
        self.write(&note)
    }

    /// Libraries from before it moved. They're still there until somebody deletes them.
    pub fn before(&self) -> Vec<PathBuf> {
        let mut before = self.note().before;
        before.retain(|folder| !self.fixed && is_library(folder));
        before
    }

    fn write(&self, note: &Note) -> Result<(), Error> {
        let text = serde_json::to_vec(note)
            .map_err(|_| refuse("That folder has a name that Studio can't use."))?;
        fs::create_dir_all(&self.usual)?;
        let write = |file: &mut fs::File| Ok(file.write_all(&text)?);
        place_file(&self.usual.join(NOTE), write, &|| Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{Store, delete_library};

    #[test]
    fn a_library_is_found_where_it_was_put() {
        let folder = tempfile::tempdir().unwrap();
        let (usual, other) = (folder.path().join("usual"), folder.path().join("other"));
        let places = Places::new(usual.clone());
        assert_eq!(places.look(), Place::New(usual.clone()));
        drop(Store::open(&usual).unwrap());
        assert_eq!(places.look(), Place::There(usual.clone()));
        assert!(places.before().is_empty());

        // It moves to another drive, which isn't always there.
        drop(Store::open(&other).unwrap());
        places.choose(&other).unwrap();
        assert_eq!(places.look(), Place::There(other.clone()));
        assert_eq!(places.before(), std::slice::from_ref(&usual));
        let away = folder.path().join("away");
        fs::rename(&other, &away).unwrap();
        assert_eq!(places.look(), Place::Gone(other.clone()));
        fs::rename(&away, &other).unwrap();
        delete_library(&usual).unwrap();
        assert!(places.before().is_empty());
        // What says where it is stays, although it's in the same folder.
        assert_eq!(places.look(), Place::There(other.clone()));

        // And back again.
        drop(Store::open(&usual).unwrap());
        places.choose(&usual).unwrap();
        assert_eq!(places.look(), Place::There(usual.clone()));
        assert_eq!(places.before(), std::slice::from_ref(&other));

        // Something else is written there. Then it's looked for in the usual place.
        fs::write(usual.join(NOTE), "nonsense").unwrap();
        assert_eq!(places.look(), Place::There(usual.clone()));
        let fixed = Places::fixed(folder.path().join("nowhere"));
        assert_eq!(fixed.look(), Place::There(folder.path().join("nowhere")));
    }

    #[test]
    fn a_library_never_gets_mixed_up_with_other_files() {
        let folder = tempfile::tempdir().unwrap();
        let picked = folder.path();
        assert_eq!(find_room(picked).unwrap(), Room::Free(picked.to_owned()));
        // Something is in there, so it gets a folder of its own.
        fs::write(picked.join("holiday.jpg"), "mine").unwrap();
        let inside = picked.join(NAME);
        assert_eq!(find_room(picked).unwrap(), Room::Free(inside.clone()));
        fs::create_dir(&inside).unwrap();
        assert_eq!(find_room(picked).unwrap(), Room::Free(inside.clone()));
        fs::write(inside.join("notes.txt"), "mine").unwrap();
        assert!(find_room(picked).is_err());
        fs::remove_file(inside.join("notes.txt")).unwrap();
        // One that's there already is found from both.
        drop(Store::open(&inside).unwrap());
        for folder in [picked, &inside] {
            assert_eq!(find_room(folder).unwrap(), Room::Library(inside.clone()));
        }
        // The top of a drive.
        let top = picked.ancestors().last().unwrap();
        if let Ok(Room::Free(room)) = find_room(top) {
            assert_eq!(room, top.join(NAME));
        }
    }
}
