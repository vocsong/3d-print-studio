//! Putting a finished file where the user wants it.

use crate::Error;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

/// In words for the user.
fn unsaved(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Error::DiskFull,
        io::ErrorKind::PermissionDenied => Error::Job(
            "It can't be saved there. The folder is protected, or the old file is still open."
                .to_owned(),
        ),
        io::ErrorKind::NotFound => Error::Job("That folder isn't there any more.".to_owned()),
        _ => Error::Io(error),
    }
}

/// The whole path of the folder that a file is in, because Windows can't put a new file in place of
/// an old one with a very long path otherwise.
pub fn folder_of(path: &Path) -> Result<PathBuf, Error> {
    let missing = || unsaved(io::ErrorKind::NotFound.into());
    let folder = path.parent().ok_or_else(missing)?;
    match folder.canonicalize() {
        Ok(folder) => Ok(folder),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(unsaved(error)),
        Err(_) => Ok(folder.to_owned()),
    }
}

/// What the names of files begin with that aren't complete yet.
const UNFINISHED: &str = ".studio-export-";

/// Deletes what [`place_file`] left in this folder when the computer went off in the middle. Another
/// Studio may be writing one right now, so only what's older than a day goes.
pub fn delete_unfinished(folder: &Path) {
    const OLD: Duration = Duration::from_secs(24 * 60 * 60);
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(UNFINISHED);
        let written = entry.metadata().and_then(|known| known.modified());
        let old = written.is_ok_and(|time| time.elapsed().is_ok_and(|age| age > OLD));
        if ours && old {
            // If that doesn't work, it's tried again the next time.
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Writes next to the old file first, so nobody ever sees half of the new one. Until the very last
/// step it can still be stopped, and then the old one stays.
pub fn place_file(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), Error>,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<(), Error> {
    let folder = folder_of(path)?;
    let name = path.file_name();
    let name = name.ok_or_else(|| unsaved(io::ErrorKind::NotFound.into()))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(UNFINISHED);
    #[cfg(unix)]
    {
        // As for any other file the user saves. Temporary files are private otherwise.
        use std::{fs::Permissions, os::unix::fs::PermissionsExt as _};
        builder.permissions(Permissions::from_mode(0o666));
    }
    let mut file = builder.tempfile_in(&folder).map_err(unsaved)?;
    write(file.as_file_mut()).map_err(|error| match error {
        Error::Io(error) => unsaved(error),
        other => other,
    })?;
    file.as_file().sync_all().map_err(unsaved)?;
    check()?;
    let placed = file.persist(folder.join(name));
    placed.map_err(|failed| unsaved(failed.error))?;
    Ok(())
}
