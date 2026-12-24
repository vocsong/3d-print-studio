//! The files a worker makes, seen from both sides.

use crate::{Failure, nonsense};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read as _},
    path::PathBuf,
};
use studio_core::Error;

/// Everything one task may write.
pub const MAX_OUTPUT_BYTES: u64 = 128 * 1024 * 1024;
/// How a file's name ends, and what the library calls it.
const KINDS: [(&str, &str); 8] = [
    ("stl", "mesh"),
    ("brep", "solid"),
    ("png", "texture"),
    // Where a picture sits on a mesh.
    ("uv", "texture corners"),
    // A 3MF too, but one that a printer can use.
    ("gcode", "slice"),
    // For the user to keep. The library never does.
    ("3mf", "export"),
    ("step", "export"),
    ("glb", "export"),
];

/// What the library calls a file with this name, or `None` if a worker can't make those.
pub fn library_kind(name: &str) -> Option<&'static str> {
    let (_, end) = name.rsplit_once('.')?;
    let kind = KINDS.iter().find(|(known, _)| *known == end);
    kind.map(|(_, kind)| *kind)
}

/// The worker's side. Files are named after their contents, so equal ones are written once.
pub struct Output {
    folder: PathBuf,
    left: u64,
    written: HashSet<String>,
}

impl Output {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            left: MAX_OUTPUT_BYTES,
            written: HashSet::new(),
        }
    }

    /// Writes a file and returns its name.
    pub fn put(&mut self, bytes: &[u8], kind: &str) -> Result<String, Failure> {
        let hash: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let name = format!("{hash}.{kind}");
        if self.written.contains(&name) {
            return Ok(name);
        }
        self.left = self
            .left
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| Failure::refused("The result takes more than 128 MiB."))?;
        fs::write(self.folder.join(&name), bytes)?;
        self.written.insert(name.clone());
        Ok(name)
    }
}

/// The app's side. Reads only files the worker could have named, and no more than it was allowed
/// to write, so a worker that a hostile file took over can't point at anything else.
#[derive(Debug)]
pub struct Files {
    folder: PathBuf,
    left: u64,
}

impl Files {
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            left: MAX_OUTPUT_BYTES,
        }
    }

    /// Opens a file. Asking for the same one twice counts twice.
    pub fn open(&mut self, name: &str) -> Result<io::Take<fs::File>, Error> {
        let (hash, _) = name.split_once('.').ok_or_else(nonsense)?;
        let known = library_kind(name).is_some() && name.matches('.').count() == 1;
        let hex = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        if hash.len() != 64 || !hash.bytes().all(hex) || !known {
            return Err(nonsense());
        }
        let path = self.folder.join(name);
        let found = fs::symlink_metadata(&path)?;
        if !found.is_file() {
            return Err(nonsense());
        }
        self.left = self.left.checked_sub(found.len()).ok_or_else(nonsense)?;
        Ok(fs::File::open(path)?.take(found.len()))
    }

    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        self.open(name)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}
