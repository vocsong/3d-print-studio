//! The app's side of an export: having it made, then putting it where the user wants it.

use crate::work::{EXPORT, Export, Reply, Request};
use std::{
    fs::File,
    io::{self, Write as _},
    path::Path,
};
use studio_core::{AssetId, Error, Store, place_file};
use studio_edit::input_name;
use studio_scene::Scene;
use studio_worker::{Worker, nonsense};

/// What the user should know about a finished export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub notes: Vec<String>,
}

/// Writes a file for other programs at `path`. What's there already is only replaced once the new
/// file is complete. Calls `check` often, and stops as soon as it fails.
pub fn export(
    store: &Store,
    worker: &Worker,
    scene: Scene<i64>,
    export: Export,
    path: &Path,
    check: impl Fn() -> Result<(), Error>,
) -> Result<Exported, Error> {
    let request = Request { scene, export };
    let mut inputs = Vec::new();
    for file in request.export.files(&request.scene) {
        check()?;
        inputs.push((input_name(file), store.read_asset(AssetId(file))?));
    }
    let inputs: Vec<_> = inputs.iter().map(|(n, b)| (n.as_str(), &b[..])).collect();
    let folder = store.work_folder()?;
    let (reply, mut made): (Reply, _) =
        worker.run(EXPORT, &request, &inputs, folder.path(), &check)?;
    let ending = reply.file.rsplit_once('.').map(|(_, ending)| ending);
    if ending != Some(request.export.ending()) {
        return Err(nonsense());
    }
    let mut file = made.open(&reply.file)?;
    check()?;
    put(&mut file, path, &check)?;
    Ok(Exported { notes: reply.notes })
}

/// Saves a file from the library as it is.
pub fn export_file(
    store: &Store,
    file: AssetId,
    path: &Path,
    check: impl Fn() -> Result<(), Error>,
) -> Result<Exported, Error> {
    let bytes = store.read_asset(file)?;
    put(&mut &bytes[..], path, &check)?;
    Ok(Exported { notes: Vec::new() })
}

/// Copies `from` to that place. See [`place_file`].
fn put(
    from: &mut impl io::Read,
    path: &Path,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<(), Error> {
    let write = |file: &mut File| {
        let mut part = vec![0; 256 * 1024];
        loop {
            check()?;
            let size = from.read(&mut part)?;
            if size == 0 {
                return Ok(());
            }
            file.write_all(&part[..size])?;
        }
    };
    place_file(path, write, check)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    #[test]
    fn it_can_be_stopped_until_the_very_last_step() {
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("lamp.stl");
        let bytes = vec![7; 1_000_000];
        let there = || fs::read_dir(place.path()).unwrap().count();
        let mut moments = 0;
        loop {
            fs::write(&path, "the old one").unwrap();
            let asked = Cell::new(0);
            let check = || {
                asked.set(asked.get() + 1);
                if asked.get() > moments {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            };
            let done = put(&mut &bytes[..], &path, &check);
            assert_eq!(there(), 1);
            if done.is_ok() {
                break;
            }
            assert_eq!(fs::read(&path).unwrap(), b"the old one");
            moments += 1;
        }
        assert!(moments > 5, "{moments}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn a_very_long_path_works_too() {
        let place = tempfile::tempdir().unwrap();
        let mut folder = place.path().canonicalize().unwrap();
        while folder.as_os_str().len() < 300 {
            folder = folder.join("a folder with a long name");
        }
        fs::create_dir_all(&folder).unwrap();
        // The way a user's program would write it.
        let folder = folder
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned();
        let path = Path::new(&folder).join("a.stl");
        for bytes in [&b"one"[..], b"another"] {
            put(&mut &bytes[..], &path, &|| Ok(())).unwrap();
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}
