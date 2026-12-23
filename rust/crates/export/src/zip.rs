//! Writes the plain kind of zip file that 3MF uses.

use flate2::{Compression, write::DeflateEncoder};
use std::io::Write as _;

/// Version 2.0 of the format, times ten. Every program can read that.
const VERSION: u16 = 20;
const DEFLATED: u16 = 8;
/// The first day a zip can have, so that the same project always gives the same file.
const DATE: u16 = 1 << 5 | 1;

/// Packs files with plain English names. Together they have to stay under 4 GiB.
pub fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut zip, mut list) = (Vec::new(), Vec::new());
    for (name, bytes) in files {
        let mut packer = DeflateEncoder::new(Vec::new(), Compression::default());
        let packed = packer.write_all(bytes).and_then(|()| packer.finish());
        let packed = packed.expect("writing to memory doesn't fail");
        let start = zip.len() as u32;

        let mut facts = Vec::new();
        for number in [VERSION, 0, DEFLATED, 0, DATE] {
            facts.extend(number.to_le_bytes());
        }
        let sizes = [packed.len(), bytes.len()].map(|size| size as u32);
        for number in [crc32fast::hash(bytes), sizes[0], sizes[1]] {
            facts.extend(number.to_le_bytes());
        }
        // The length of the name, and of nothing after it.
        facts.extend((name.len() as u16).to_le_bytes());
        facts.extend([0; 2]);

        zip.extend(b"PK\x03\x04");
        zip.extend(&facts);
        zip.extend(name.as_bytes());
        zip.extend(packed);

        list.extend(b"PK\x01\x02");
        list.extend(VERSION.to_le_bytes());
        list.extend(&facts);
        // No comment, the first disk, and no special kind of file.
        list.extend([0; 10]);
        list.extend(start.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (start, size, count) = (zip.len() as u32, list.len() as u32, files.len() as u16);
    zip.extend(list);
    zip.extend(b"PK\x05\x06");
    zip.extend([0; 4]);
    zip.extend(count.to_le_bytes());
    zip.extend(count.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(start.to_le_bytes());
    zip.extend([0; 2]);
    zip
}
