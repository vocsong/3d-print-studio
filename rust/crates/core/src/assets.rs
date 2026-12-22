//! Files are stored under their SHA-256 and never change.

use crate::{AssetId, Changes, Error, Store, create_private_dir, hex};
use rusqlite::OptionalExtension as _;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub const MAX_ASSET_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub id: AssetId,
    pub sha256: String,
    pub size: u64,
    pub filename: String,
    pub kind: String,
}

/// A file that is safely on disk but doesn't belong to anything yet.
#[derive(Debug, Clone)]
pub struct StagedAsset {
    sha256: String,
    size: u64,
    filename: String,
    kind: String,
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
        let mut file = tempfile::NamedTempFile::new_in(self.root.join("incoming"))?;
        let (sha256, size) = copy_hashing(&mut source.take(limit + 1), file.as_file_mut())?;
        match size {
            0 => return Err(Error::EmptyFile),
            size if size > limit => return Err(Error::TooLarge),
            _ => {}
        }
        file.as_file().sync_all()?;

        let target = self.blob(&sha256);
        let folder = target.parent().expect("blobs live in a subfolder");
        create_private_dir(folder)?;
        match file.persist_noclobber(&target) {
            Ok(_) => sync_folder(folder)?,
            // The same content is already here. Make sure it's still intact before relying on it.
            Err(error) if target.exists() => {
                drop(error);
                check(&target, &sha256)?;
            }
            Err(error) => return Err(error.error.into()),
        }
        Ok(StagedAsset {
            sha256,
            size,
            filename: display_name(filename),
            kind: kind.to_owned(),
        })
    }

    pub fn asset(&self, id: AssetId) -> Result<Asset, Error> {
        self.db()
            .query_row(
                "SELECT id, sha256, size, filename, kind FROM assets WHERE id = ?1",
                [id.0],
                |row| {
                    Ok(Asset {
                        id: AssetId(row.get(0)?),
                        sha256: row.get(1)?,
                        size: row.get(2)?,
                        filename: row.get(3)?,
                        kind: row.get(4)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound("file"))
    }

    /// Reads a stored file, checking it still matches its fingerprint.
    pub fn read_asset(&self, id: AssetId) -> Result<Vec<u8>, Error> {
        let asset = self.asset(id)?;
        let bytes = match fs::read(self.blob(&asset.sha256)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Error::Damaged),
            result => result?,
        };
        if hex(&Sha256::digest(&bytes)) != asset.sha256 {
            return Err(Error::Damaged);
        }
        Ok(bytes)
    }

    fn blob(&self, sha256: &str) -> PathBuf {
        let (folder, name) = sha256.split_at(2);
        self.root.join("assets").join(folder).join(name)
    }
}

impl Changes<'_> {
    pub fn add_asset(&self, staged: &StagedAsset) -> Result<AssetId, Error> {
        self.0.execute(
            "INSERT INTO assets (sha256, size, filename, kind) VALUES (?1, ?2, ?3, ?4)",
            (&staged.sha256, staged.size, &staged.filename, &staged.kind),
        )?;
        Ok(AssetId(self.0.last_insert_rowid()))
    }
}

fn copy_hashing(source: &mut dyn Read, target: &mut dyn Write) -> Result<(String, u64), Error> {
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

fn check(path: &Path, sha256: &str) -> Result<(), Error> {
    let (found, _) = copy_hashing(&mut File::open(path)?, &mut io::sink())?;
    if found == sha256 {
        Ok(())
    } else {
        Err(Error::Damaged)
    }
}

/// Windows records the new name with the file. Elsewhere the folder needs its own sync.
fn sync_folder(folder: &Path) -> Result<(), Error> {
    if cfg!(unix) {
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
    fn names_are_only_for_display() {
        assert_eq!(display_name("C:\\models\\part.stl"), "part.stl");
        assert_eq!(display_name("../../etc/passwd"), "passwd");
        assert_eq!(display_name("a\u{0}b\n.stl"), "ab.stl");
        assert_eq!(display_name("folder/"), "file");
        assert_eq!(display_name(&"x".repeat(500)).len(), 160);
    }
}
