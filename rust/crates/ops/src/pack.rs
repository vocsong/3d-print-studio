//! One compressed file with many files in it, written and read from front to back. It's a plain
//! `tar.gz`, so other programs can open it too. A list with the size and fingerprint of each file
//! comes first.

use crate::{Check, Progress, refuse};
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};
use studio_core::Error;

/// The name of the list.
const LIST: &str = "list.json";
const BLOCK: usize = 512;
/// The largest list that's read. That's enough for 200,000 files.
const MOST_LIST: u64 = 32 * 1024 * 1024;
const MOST_FILES: usize = 200_000;
/// Longer names don't fit in the old form of the format.
const MOST_NAME: usize = 100;
/// The largest size that fits in it.
const MOST_SIZE: u64 = 0o77_777_777_777;

/// A file in a pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// What comes first in a pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List<T> {
    /// What kind of file this is.
    pub kind: String,
    /// Goes up when older versions of Studio can't read it any more.
    pub version: u32,
    /// Everything else about it.
    pub about: T,
    /// In the order in which they follow.
    pub files: Vec<Entry>,
}

impl<T> List<T> {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The size and fingerprint of a file on the drive.
pub fn entry(name: &str, path: &Path, check: Check<'_>) -> Result<Entry, Error> {
    let mut file = File::open(path)?;
    let (mut hash, mut size) = (Sha256::new(), 0);
    let mut part = vec![0; 256 * 1024];
    loop {
        check()?;
        match file.read(&mut part)? {
            0 => break,
            read => {
                hash.update(&part[..read]);
                size += read as u64;
            }
        }
    }
    Ok(Entry {
        name: name.to_owned(),
        size,
        sha256: hex(&hash.finalize()),
    })
}

/// The block in front of a file.
fn head(name: &str, size: u64) -> Result<[u8; BLOCK], Error> {
    if name.is_empty() || name.len() > MOST_NAME || size > MOST_SIZE {
        return Err(refuse("One of the files is too large for this."));
    }
    let mut block = [0; BLOCK];
    let mut put = |at: usize, text: &str| {
        block[at..at + text.len()].copy_from_slice(text.as_bytes());
    };
    put(0, name);
    put(100, "0000600\0");
    put(108, "0000000\0");
    put(116, "0000000\0");
    put(124, &format!("{size:011o}\0"));
    put(136, "00000000000\0");
    // The sum counts itself as spaces.
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\x0000");
    let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(block)
}

/// What the block in front of a file says: its name and size. `None` at the end.
fn read_head(block: &[u8; BLOCK]) -> Option<Option<(String, u64)>> {
    if block.iter().all(|byte| *byte == 0) {
        return Some(None);
    }
    let text = |from: usize, to: usize| {
        let part = &block[from..to];
        let end = part
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(part.len());
        str::from_utf8(&part[..end]).ok()
    };
    let size = u64::from_str_radix(text(124, 136)?.trim(), 8).ok()?;
    let (name, same) = (text(0, 100)?.to_owned(), head(text(0, 100)?, size).ok()?);
    // Only what this writes itself is read. There are many other forms, with links and the like.
    (same == *block).then_some(Some((name, size)))
}

fn padding(size: u64) -> usize {
    (BLOCK - (size % BLOCK as u64) as usize) % BLOCK
}

/// Finds the content of a file in a list.
pub type Open<'a> = &'a dyn Fn(&Entry) -> Result<Box<dyn Read>, Error>;

/// Writes a pack. `open` finds the content of each file in the list. If one isn't what the list
/// says, it fails.
pub fn write<T: Serialize>(
    to: &mut File,
    list: &List<T>,
    open: Open<'_>,
    progress: Progress<'_>,
    check: Check<'_>,
) -> Result<(), Error> {
    let text = serde_json::to_vec(list)?;
    if text.len() as u64 > MOST_LIST || list.files.len() > MOST_FILES {
        return Err(refuse("There are too many files for this."));
    }
    let mut out = GzEncoder::new(BufWriter::new(&mut *to), Compression::fast());
    out.write_all(&head(LIST, text.len() as u64)?)?;
    out.write_all(&text)?;
    out.write_all(&[0; BLOCK][..padding(text.len() as u64)])?;
    let (mut done, all) = (0, list.bytes());
    let mut part = vec![0; 256 * 1024];
    for file in &list.files {
        out.write_all(&head(&file.name, file.size)?)?;
        let (mut hash, mut left) = (Sha256::new(), file.size);
        let mut from = open(file)?;
        loop {
            check()?;
            let read = from.read(&mut part)?;
            if read == 0 {
                break;
            }
            left = left.checked_sub(read as u64).ok_or(Error::Damaged)?;
            hash.update(&part[..read]);
            out.write_all(&part[..read])?;
            done += read as u64;
            progress(done, all);
        }
        if left > 0 || hex(&hash.finalize()) != file.sha256 {
            return Err(Error::Damaged);
        }
        out.write_all(&[0; BLOCK][..padding(file.size)])?;
    }
    out.write_all(&[0; 2 * BLOCK])?;
    out.finish()?.flush()?;
    Ok(())
}

/// A pack that's being read.
pub struct Reader<T> {
    from: GzDecoder<BufReader<File>>,
    pub list: List<T>,
    next: usize,
}

/// One file in a pack. Whoever reads it has to check its fingerprint.
pub struct Content<'a> {
    from: &'a mut dyn Read,
    left: u64,
    after: usize,
}

impl Read for Content<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let most = into
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if most == 0 {
            return Ok(0);
        }
        let read = self.from.read(&mut into[..most])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read as u64;
        Ok(read)
    }
}

impl Content<'_> {
    fn end(mut self) -> io::Result<()> {
        io::copy(&mut self, &mut io::sink())?;
        let mut rest = [0; BLOCK];
        self.from.read_exact(&mut rest[..self.after])
    }
}

/// In words for the user. A file that breaks off or was changed gives all kinds of errors.
fn unreadable(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => {
            refuse("The file is damaged, or it isn't complete.")
        }
        _ => error.into(),
    }
}

impl<T: DeserializeOwned> Reader<T> {
    /// Reads the list. Everything in it is only a claim until the files were read too.
    pub fn open(path: &Path, kind: &str, version: u32) -> Result<Self, Error> {
        let other = || refuse("That isn't a file that Studio made for this.");
        let mut from = GzDecoder::new(BufReader::new(File::open(path)?));
        let mut block = [0; BLOCK];
        from.read_exact(&mut block).map_err(|_| other())?;
        let (name, size) = read_head(&block).flatten().ok_or_else(other)?;
        if name != LIST || size > MOST_LIST {
            return Err(other());
        }
        let mut text = vec![0; size as usize];
        from.read_exact(&mut text).map_err(unreadable)?;
        from.read_exact(&mut block[..padding(size)])
            .map_err(unreadable)?;
        /// Enough to know what it is, whatever a newer version adds.
        #[derive(Deserialize)]
        struct Head {
            kind: String,
            version: u32,
        }
        let head: Head = serde_json::from_slice(&text).map_err(|_| other())?;
        if head.kind != kind {
            return Err(other());
        }
        if head.version > version {
            return Err(Error::NewerData);
        }
        let list: List<T> = serde_json::from_slice(&text).map_err(|_| other())?;
        let mut names = HashSet::new();
        let mut files = list.files.iter();
        // Larger ones can't be in it, and their sum could be more than fits in a number.
        let fine = files.all(|file| file.size <= MOST_SIZE && names.insert(&file.name));
        if list.files.len() > MOST_FILES || !fine {
            return Err(other());
        }
        Ok(Self {
            from,
            list,
            next: 0,
        })
    }

    /// Hands each file to `take`, in order. It has to be exactly what the list says, up to the end.
    pub fn each(
        mut self,
        take: &mut dyn FnMut(&Entry, &mut dyn Read) -> Result<(), Error>,
        progress: Progress<'_>,
        check: Check<'_>,
    ) -> Result<(), Error> {
        let damaged = || refuse("The file is damaged, or it isn't complete.");
        let (mut done, all) = (0, self.list.bytes());
        let mut block = [0; BLOCK];
        while let Some(file) = self.list.files.get(self.next) {
            check()?;
            self.from.read_exact(&mut block).map_err(unreadable)?;
            if read_head(&block).flatten() != Some((file.name.clone(), file.size)) {
                return Err(damaged());
            }
            let mut content = Content {
                from: &mut self.from,
                left: file.size,
                after: padding(file.size),
            };
            take(file, &mut content).map_err(|error| match error {
                Error::Damaged => damaged(),
                Error::Io(error) => unreadable(error),
                other => other,
            })?;
            content.end().map_err(unreadable)?;
            done += file.size;
            progress(done, all);
            self.next += 1;
        }
        for _ in 0..2 {
            self.from.read_exact(&mut block).map_err(unreadable)?;
            if read_head(&block) != Some(None) {
                return Err(damaged());
            }
        }
        // This also checks the sum at the end of the compressed file.
        if self.from.read(&mut block).map_err(unreadable)? != 0 {
            return Err(damaged());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, io::Cursor};

    fn nothing(_: u64, _: u64) {}

    fn fine() -> Result<(), Error> {
        Ok(())
    }

    fn list(files: &[(&str, &[u8])]) -> List<u32> {
        let entry = |(name, bytes): &(&str, &[u8])| Entry {
            name: (*name).to_owned(),
            size: bytes.len() as u64,
            sha256: hex(&Sha256::digest(bytes)),
        };
        List {
            kind: "test".to_owned(),
            version: 2,
            about: 7,
            files: files.iter().map(entry).collect(),
        }
    }

    const LARGE: &[u8] = &[7; 300_000];
    const FILES: [(&str, &[u8]); 4] = [
        ("empty", b""),
        ("a/small", b"small"),
        ("exact", &[1; BLOCK]),
        ("large", LARGE),
    ];

    fn packed(files: &'static [(&str, &[u8])], list: &List<u32>) -> Result<Vec<u8>, Error> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("pack");
        let open = |entry: &Entry| {
            let (_, bytes) = files.iter().find(|(name, _)| *name == entry.name).unwrap();
            Ok(Box::new(Cursor::new(*bytes)) as Box<dyn Read>)
        };
        let mut file = File::create_new(&path).unwrap();
        write(&mut file, list, &open, &nothing, &fine)?;
        drop(file);
        Ok(fs::read(path).unwrap())
    }

    fn unpacked(bytes: &[u8], version: u32) -> Result<Vec<(String, Vec<u8>)>, Error> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("pack");
        fs::write(&path, bytes).unwrap();
        let reader = Reader::<u32>::open(&path, "test", version)?;
        assert_eq!(reader.list.about, 7);
        let mut found = Vec::new();
        reader.each(
            &mut |entry, content| {
                let mut bytes = Vec::new();
                content.read_to_end(&mut bytes)?;
                if hex(&Sha256::digest(&bytes)) != entry.sha256 {
                    return Err(Error::Damaged);
                }
                found.push((entry.name.clone(), bytes));
                Ok(())
            },
            &nothing,
            &fine,
        )?;
        Ok(found)
    }

    #[test]
    fn what_goes_in_comes_out() {
        let bytes = packed(&FILES, &list(&FILES)).unwrap();
        // It's compressed.
        assert!(bytes.len() < 5000, "{}", bytes.len());
        let found = unpacked(&bytes, 2).unwrap();
        let expected = FILES.map(|(name, bytes)| (name.to_owned(), bytes.to_vec()));
        assert_eq!(found, expected);
        assert!(matches!(unpacked(&bytes, 1), Err(Error::NewerData)));
        // Nobody has to read a file to get to the next.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("pack");
        fs::write(&path, &bytes).unwrap();
        let count = Cell::new(0);
        let reader = Reader::<u32>::open(&path, "test", 2).unwrap();
        let mut skip = |_: &Entry, _: &mut dyn Read| {
            count.set(count.get() + 1);
            Ok(())
        };
        reader.each(&mut skip, &nothing, &fine).unwrap();
        assert_eq!(count.get(), 4);
        assert!(Reader::<u32>::open(&path, "other", 2).is_err());
    }

    /// Whatever happened to the file, it's noticed.
    #[test]
    fn a_damaged_pack_is_refused() {
        let good = packed(&FILES, &list(&FILES)).unwrap();
        for cut in [0, 1, 10, 100, good.len() / 2, good.len() - 1] {
            assert!(unpacked(&good[..cut], 2).is_err(), "{cut}");
        }
        for at in (0..good.len()).step_by(7) {
            let mut bad = good.clone();
            bad[at] ^= 0x10;
            // A few bits mean nothing, such as when it was made. Then everything is still there.
            if let Ok(found) = unpacked(&bad, 2) {
                assert_eq!(found, unpacked(&good, 2).unwrap(), "{at}");
            }
        }
        let mut longer = good.clone();
        longer.extend(b"more");
        // What follows isn't a part of it.
        assert_eq!(unpacked(&longer, 2).unwrap().len(), 4);
    }

    #[test]
    fn a_list_that_is_wrong_is_never_written() {
        let change = |change: &dyn Fn(&mut Entry)| {
            let mut list = list(&FILES);
            change(&mut list.files[1]);
            packed(&FILES, &list)
        };
        assert!(change(&|_| {}).is_ok());
        assert!(matches!(change(&|f| f.size = 4), Err(Error::Damaged)));
        assert!(matches!(change(&|f| f.size = 6), Err(Error::Damaged)));
        let other = |f: &mut Entry| f.sha256 = hex(&Sha256::digest(b"other"));
        assert!(matches!(change(&other), Err(Error::Damaged)));
    }

    #[test]
    fn sizes_that_nothing_has_are_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("pack");
        let open = |size: u64| {
            let mut list = list(&FILES);
            list.files.iter_mut().for_each(|file| file.size = size);
            let text = serde_json::to_vec(&list).unwrap();
            let mut out = GzEncoder::new(File::create(&path).unwrap(), Compression::fast());
            out.write_all(&head(LIST, text.len() as u64).unwrap())
                .unwrap();
            out.write_all(&text).unwrap();
            out.write_all(&[0; BLOCK][..padding(text.len() as u64)])
                .unwrap();
            out.finish().unwrap();
            Reader::<u32>::open(&path, "test", 2)
        };
        assert!(open(MOST_SIZE).is_ok());
        for size in [MOST_SIZE + 1, u64::MAX / 2, u64::MAX] {
            assert!(open(size).is_err(), "{size}");
        }
    }

    #[test]
    fn only_plain_files_are_read() {
        let good = head("a/b", 12).unwrap();
        assert_eq!(read_head(&good), Some(Some(("a/b".to_owned(), 12))));
        assert_eq!(read_head(&[0; BLOCK]), Some(None));
        // A link, another sum, and a name that goes on.
        for (at, byte) in [(156, b'2'), (150, b'7'), (345, b'x')] {
            let mut bad = good;
            bad[at] = byte;
            assert_eq!(read_head(&bad), None);
        }
        assert!(head(&"x".repeat(101), 1).is_err());
        assert!(head("x", MOST_SIZE + 1).is_err());
    }
}
