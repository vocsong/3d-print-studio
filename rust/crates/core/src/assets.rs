//! Files are stored under their SHA-256 and never change.

use crate::{AssetId, Changes, Error, Store, create_private_dir, hex, unused::Hold};
use rusqlite::{Connection, OptionalExtension as _, Row};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, atomic::Ordering},
};

pub const MAX_ASSET_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub id: AssetId,
    pub sha256: String,
    pub size: u64,
    pub filename: String,
    pub kind: String,
    pub created_at: String,
}

/// A file that is safely on disk but doesn't belong to anything yet.
#[derive(Debug, Clone)]
pub struct StagedAsset {
    /// The data folder that holds it. It can't be added to another one.
    root: PathBuf,
    sha256: String,
    size: u64,
    filename: String,
    kind: String,
    /// So that it isn't taken for a file that nothing uses.
    _hold: Arc<Hold>,
}

impl StagedAsset {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The same content, as another file.
    pub fn named(&self, filename: &str, kind: &str) -> Self {
        Self {
            filename: display_name(filename),
            kind: kind.to_owned(),
            ..self.clone()
        }
    }
}

impl Store {
    /// Copies a file into the store. Add it with [`Changes::add_asset`] to keep it.
    pub fn stage(
        &self,
        source: &mut dyn Read,
        filename: &str,
        kind: &str,
    ) -> Result<StagedAsset, Error> {
        self.stage_up_to(source, filename, kind, MAX_ASSET_BYTES)
    }

    fn stage_up_to(
        &self,
        source: &mut dyn Read,
        filename: &str,
        kind: &str,
        limit: u64,
    ) -> Result<StagedAsset, Error> {
        // The incoming folder is ours alone, and is empty each time Studio starts.
        let number = self.next_incoming.fetch_add(1, Ordering::Relaxed);
        let incoming = Incoming(self.root.join("incoming").join(number.to_string()));
        let mut file = File::create_new(&incoming.0)?;
        let (sha256, size) = copy_hashing(&mut source.take(limit + 1), &mut file)?;
        match size {
            0 => return Err(Error::EmptyFile),
            size if size > limit => return Err(Error::TooLarge),
            _ => {}
        }
        file.sync_all()?;
        drop(file);

        // One at a time, so nobody relies on a file whose name is still on its way to the drive.
        let _turn = self
            .publishing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let target = blob(&self.root, &sha256);
        let hold = Hold::new(&self.held, &sha256);
        publish(&incoming.0, &target, &sha256, size, sync_names)?;
        Ok(StagedAsset {
            _hold: hold,
            root: self.root.clone(),
            sha256,
            size,
            filename: display_name(filename),
            kind: kind.to_owned(),
        })
    }

    pub fn asset(&self, id: AssetId) -> Result<Asset, Error> {
        find_asset(&*self.db()?, id)
    }

    /// Files of this kind, the newest first.
    pub fn recent_assets(&self, kind: &str, limit: u32) -> Result<Vec<Asset>, Error> {
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM assets WHERE kind = ?1 ORDER BY id DESC LIMIT ?2"
        ))?;
        let assets = query
            .query_map((kind, limit), read_row)?
            .collect::<Result<_, _>>()?;
        Ok(assets)
    }

    /// Reads a file that doesn't belong to anything yet.
    pub fn read_staged(&self, staged: &StagedAsset) -> Result<Vec<u8>, Error> {
        read_bytes(&self.root, &staged.sha256, staged.size)
    }

    /// Reads a stored file, checking it still matches its fingerprint.
    pub fn read_asset(&self, id: AssetId) -> Result<Vec<u8>, Error> {
        read_blob(&self.root, &self.asset(id)?)
    }
}

const COLUMNS: &str = "id, sha256, size, filename, kind, created_at";

fn read_row(row: &Row<'_>) -> rusqlite::Result<Asset> {
    Ok(Asset {
        id: AssetId(row.get(0)?),
        sha256: row.get(1)?,
        size: row.get(2)?,
        filename: row.get(3)?,
        kind: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn find_asset(db: &Connection, id: AssetId) -> Result<Asset, Error> {
    let query = format!("SELECT {COLUMNS} FROM assets WHERE id = ?1");
    db.query_row(&query, [id.0], read_row)
        .optional()?
        .ok_or(Error::NotFound("file"))
}

pub(crate) fn blob(root: &Path, sha256: &str) -> PathBuf {
    let (folder, name) = sha256.split_at(2);
    root.join("assets").join(folder).join(name)
}

fn read_blob(root: &Path, asset: &Asset) -> Result<Vec<u8>, Error> {
    read_bytes(root, &asset.sha256, asset.size)
}

fn read_bytes(root: &Path, sha256: &str, size: u64) -> Result<Vec<u8>, Error> {
    let file = open_blob(&blob(root, sha256), size)?;
    let mut bytes = Vec::new();
    // One byte more than expected, so a file that grew meanwhile is noticed but never loaded whole.
    file.take(size + 1).read_to_end(&mut bytes)?;
    if hex(&Sha256::digest(&bytes)) != sha256 {
        return Err(Error::Damaged);
    }
    Ok(bytes)
}

/// Opens a stored file only if it's there and has the right size.
pub(crate) fn open_blob(path: &Path, size: u64) -> Result<File, Error> {
    let file = match File::open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Error::Damaged),
        result => result?,
    };
    if file.metadata()?.len() != size {
        return Err(Error::Damaged);
    }
    Ok(file)
}

struct Incoming(PathBuf);

impl Drop for Incoming {
    fn drop(&mut self) {
        // Already gone if it was moved into place. Otherwise the next start clears it.
        let _ = fs::remove_file(&self.0);
    }
}

impl Changes<'_> {
    pub fn asset(&self, id: AssetId) -> Result<Asset, Error> {
        find_asset(&self.tx, id)
    }

    pub fn read_asset(&self, id: AssetId) -> Result<Vec<u8>, Error> {
        read_blob(self.root, &self.asset(id)?)
    }

    pub fn add_asset(&self, staged: &StagedAsset) -> Result<AssetId, Error> {
        if staged.root != self.root {
            return Err(Error::NotFound("file"));
        }
        self.tx.execute(
            "INSERT INTO assets (sha256, size, filename, kind) VALUES (?1, ?2, ?3, ?4)",
            (&staged.sha256, staged.size, &staged.filename, &staged.kind),
        )?;
        Ok(AssetId(self.tx.last_insert_rowid()))
    }

    /// Forgets a file that nothing names any more. Its content goes with the next
    /// [`Store::delete_unused`], unless another file has the same.
    pub fn delete_asset(&self, id: AssetId) -> Result<(), Error> {
        let query = "DELETE FROM assets WHERE id = ?1";
        match self.tx.execute(query, [id.0])? {
            1 => Ok(()),
            _ => Err(Error::NotFound("file")),
        }
    }
}

pub(crate) fn copy_hashing(
    source: &mut dyn Read,
    target: &mut dyn Write,
) -> Result<(String, u64), Error> {
    let (mut hash, mut size) = (Sha256::new(), 0);
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let count = match source.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok((hex(&hash.finalize()), size));
        }
        hash.update(&buffer[..count]);
        target.write_all(&buffer[..count])?;
        size += count as u64;
    }
}

fn check(path: &Path, sha256: &str, size: u64) -> Result<(), Error> {
    let (found, _) = copy_hashing(&mut open_blob(path, size)?.take(size), &mut io::sink())?;
    if found == sha256 {
        Ok(())
    } else {
        Err(Error::Damaged)
    }
}

/// Gives a finished file its permanent name. Succeeds only once the drive has recorded that name:
/// otherwise a power cut could lose the file but keep the database row that points to it.
fn publish(
    from: &Path,
    to: &Path,
    sha256: &str,
    size: u64,
    sync_names: fn(&Path) -> io::Result<()>,
) -> Result<(), Error> {
    create_private_dir(to.parent().expect("blobs live in a subfolder"))?;
    if to.exists() {
        // The same content is already here. Make sure it's intact before relying on it.
        check(to, sha256, size)?;
    } else {
        rename(from, to)?;
    }
    // Even if it was already here: an earlier attempt may have failed at this step.
    Ok(sync_names(to)?)
}

/// Waits until the drive has recorded the new name.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both are zero-terminated and outlive the call.
    match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Windows does this as part of the rename.
#[cfg(windows)]
pub(crate) fn sync_names(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn sync_names(path: &Path) -> io::Result<()> {
    // The subfolder may be new, so record its own name too.
    for folder in path.ancestors().skip(1).take(2) {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// The last part of a path, without control characters. Only ever shown, never used as a path.
fn display_name(filename: &str) -> String {
    let last = filename.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = last.chars().filter(|c| !c.is_control()).take(160).collect();
    if name.trim().is_empty() {
        "file".to_owned()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_and_empty_files_leave_nothing_behind() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let stage = |bytes: &[u8]| store.stage_up_to(&mut &*bytes, "a.stl", "original", 4);
        assert!(stage(b"1234").is_ok());
        assert!(matches!(stage(b"12345"), Err(Error::TooLarge)));
        assert!(matches!(stage(b""), Err(Error::EmptyFile)));
        let incoming = fs::read_dir(folder.path().join("incoming")).unwrap();
        assert_eq!(incoming.count(), 0);
        let stored = fs::read_dir(folder.path().join("assets")).unwrap();
        assert_eq!(stored.count(), 1);
    }

    #[test]
    fn a_file_counts_as_stored_only_once_its_name_is_on_the_drive() {
        let folder = tempfile::tempdir().unwrap();
        let (from, to) = (
            folder.path().join("new"),
            folder.path().join("ab").join("cd"),
        );
        let sha256 = hex(&Sha256::digest(b"abc"));
        let failing = |_: &Path| Err(io::Error::other("the drive didn't answer"));
        // The second time, the file is already in place, but its name still isn't safe.
        for _ in 0..2 {
            fs::write(&from, b"abc").unwrap();
            assert!(matches!(
                publish(&from, &to, &sha256, 3, failing),
                Err(Error::Io(_))
            ));
        }
        publish(&from, &to, &sha256, 3, sync_names).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"abc");
    }

    /// A damaged file could have grown to any size, so its size is checked before reading it.
    #[test]
    fn a_file_with_the_wrong_size_is_never_opened_for_reading() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("blob");
        fs::write(&path, b"abcd").unwrap();
        assert!(open_blob(&path, 4).is_ok());
        for size in [3, 5] {
            assert!(matches!(open_blob(&path, size), Err(Error::Damaged)));
        }
    }

    #[test]
    fn names_are_only_for_display() {
        assert_eq!(display_name("C:\\models\\part.stl"), "part.stl");
        assert_eq!(display_name("../../etc/passwd"), "passwd");
        assert_eq!(display_name("a\u{0}b\n.stl"), "ab.stl");
        assert_eq!(display_name("folder/"), "file");
        assert_eq!(display_name(&"x".repeat(500)).len(), 160);
    }
}
