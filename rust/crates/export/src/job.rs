//! The app's side of an export: having it made, then putting it where the user wants it.

use crate::work::{EXPORT, Export, Reply, Request};
use std::{io, path::Path};
use studio_core::{AssetId, Error, Store};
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
    save(&mut file, path)?;
    Ok(Exported { notes: reply.notes })
}

/// Saves a file from the library as it is.
pub fn export_file(store: &Store, file: AssetId, path: &Path) -> Result<Exported, Error> {
    let bytes = store.read_asset(file)?;
    save(&mut &bytes[..], path)?;
    Ok(Exported { notes: Vec::new() })
}

fn save(from: &mut impl io::Read, path: &Path) -> Result<(), Error> {
    put(from, path).map_err(|error| match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Error::DiskFull,
        io::ErrorKind::PermissionDenied => Error::Job(
            "It can't be saved there. The folder is protected, or the old file is still open."
                .to_owned(),
        ),
        io::ErrorKind::NotFound => Error::Job("That folder isn't there any more.".to_owned()),
        _ => Error::Io(error),
    })
}

/// Writes next to the old file first, so nobody ever sees half of the new one.
fn put(from: &mut impl io::Read, path: &Path) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::NotFound)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".studio-export-");
    #[cfg(unix)]
    {
        // As for any other file the user saves. Temporary files are private otherwise.
        use std::{fs::Permissions, os::unix::fs::PermissionsExt as _};
        builder.permissions(Permissions::from_mode(0o666));
    }
    let mut file = builder.tempfile_in(folder)?;
    io::copy(from, &mut file)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|failed| failed.error)?;
    Ok(())
}
