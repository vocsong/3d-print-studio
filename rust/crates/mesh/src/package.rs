//! Opens the zip file that a 3MF is, without ever writing any of it to disk. Sliced files are 3MF
//! files too.
//!
//! It reads only the plain kind of zip that 3MF uses, and refuses anything ambiguous: two readers
//! that disagree about what a file contains is how harmful files get past checks.

use crate::{MeshError, model::is_visible, xml};
use flate2::read::DeflateDecoder;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io::Read as _,
};

pub const MAX_3MF_BYTES: usize = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_DIRECTORY: usize = 1024 * 1024;
/// One file inside, such as the model.
pub const MAX_PART: usize = 512 * 1024 * 1024;
const MAX_UNPACKED: usize = 1024 * 1024 * 1024;
/// For everything except the model itself.
pub(crate) const MAX_CONFIG: usize = 2 * 1024 * 1024;
/// What Studio adds to the 3MF files it writes. With much paint it's larger than other parts.
pub const STUDIO_NOTES: &str = "Metadata/studio.v1.json";
pub const MAX_NOTES: usize = 16 * 1024 * 1024;

const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CONTENT_TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const MODEL_LINK: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
const USUAL_MODEL: &str = "3D/3dmodel.model";
/// Programs, scripts, and sliced files that would run a printer.
const EXECUTABLE: [&str; 28] = [
    "exe", "dll", "com", "bat", "cmd", "msi", "ps1", "vbs", "sh", "bash", "lua", "scr", "lnk",
    "url", "js", "mjs", "jar", "py", "rb", "html", "htm", "hta", "gcode", "gco", "bgcode", "gx",
    "g", "ngc",
];

type Result<T> = std::result::Result<T, MeshError>;

/// How large a package and what's in it may be, in bytes.
#[derive(Debug, Clone, Copy)]
pub struct PackageLimits {
    pub packed: usize,
    /// Any one file in it.
    pub part: usize,
    pub unpacked: usize,
    /// Whether it may hold instructions for a printer. Models from strangers may not.
    pub sliced: bool,
}

const MODEL: PackageLimits = PackageLimits {
    packed: MAX_3MF_BYTES,
    part: MAX_PART,
    unpacked: MAX_UNPACKED,
    sliced: false,
};

pub(crate) fn bad(reason: &'static str) -> MeshError {
    MeshError::ThreeMf(reason)
}

pub(crate) fn need(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(bad(reason)) }
}

const DAMAGED: &str = "it is incomplete or damaged";
const UNSAFE: &str = "it contains an unsafe file name";
const TOO_LARGE: &str = "it unpacks to too much data";
const MISSING: &str = "it refers to a part that isn't there";

/// A path inside the package that means the same thing everywhere and can't lead outside it.
pub(crate) fn part_name(name: Option<&str>) -> Result<&str> {
    let name = name.ok_or(bad(MISSING))?;
    let plain = !name.is_empty()
        && name.chars().count() <= 240
        && !name.contains(['\\', ':', '?', '#', '%'])
        && name.chars().all(is_visible)
        && name
            .split('/')
            .all(|piece| !piece.is_empty() && !piece.ends_with(['.', ' ']));
    need(plain, UNSAFE)?;
    Ok(name)
}

/// The same, for a path that may start at the top of the package with a slash.
pub(crate) fn link(name: Option<&str>) -> Result<&str> {
    part_name(name.map(|name| name.strip_prefix('/').unwrap_or(name)))
}

struct Entry {
    compressed: bool,
    crc: u32,
    /// Where its packed data is.
    start: usize,
    packed: usize,
    size: usize,
}

/// The files in it, by name.
pub struct Package<'a> {
    bytes: &'a [u8],
    entries: BTreeMap<String, Entry>,
    used: BTreeSet<String>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        bytes.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
}

struct Record<'a> {
    name: &'a [u8],
    /// The same name in UTF-8, for an old-style name that isn't.
    utf8_name: Option<&'a str>,
    /// The version of the zip format needed to read it, times ten.
    version: u8,
    made_on_unix: bool,
    flags: usize,
    method: usize,
    crc: u32,
    packed: usize,
    size: usize,
    attributes: usize,
    header: usize,
}

fn u64_at(bytes: &[u8], at: usize) -> Option<usize> {
    u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?)
        .try_into()
        .ok()
}

/// What a zip writes in place of a number that's in its 64-bit fields instead. Older versions of
/// Bambu Studio and PrusaSlicer do that even for small files.
const ELSEWHERE: usize = u32::MAX as usize;

/// Where the zip's list of contents starts and ends, and how many entries it has.
fn directory_place(bytes: &[u8]) -> Option<(usize, usize, usize)> {
    let tail = bytes.len().saturating_sub(65_557);
    let end = tail
        + bytes[tail..]
            .windows(4)
            .rposition(|window| window == b"PK\x05\x06")?;
    let field = |at| u16_at(bytes, end + at);
    let (disk, start_disk, on_disk, mut count, comment) =
        (field(4)?, field(6)?, field(8)?, field(10)?, field(20)?);
    let (mut size, mut start) = (u32_at(bytes, end + 12)?, u32_at(bytes, end + 16)?);
    // Nothing may be hidden before, between or after the parts of the list.
    if disk != 0 || start_disk != 0 || on_disk != count || end + 22 + comment != bytes.len() {
        return None;
    }
    let mut list_end = end;
    if count == usize::from(u16::MAX) || size == ELSEWHERE || start == ELSEWHERE {
        // The 64-bit fields come just before, with a pointer to them in between.
        let (record, pointer) = (end.checked_sub(76)?, end - 20);
        let marked = bytes[record..].starts_with(b"PK\x06\x06")
            && bytes[pointer..].starts_with(b"PK\x06\x07");
        let one_file = u32_at(bytes, record + 16)? == 0
            && u32_at(bytes, record + 20)? == 0
            && u32_at(bytes, pointer + 4)? == 0;
        let in_place = u64_at(bytes, record + 4)? == 44 && u64_at(bytes, pointer + 8)? == record;
        let wide = |at| u64_at(bytes, record + at);
        let (wide_count, wide_size, wide_start) = (wide(32)?, wide(40)?, wide(48)?);
        // Where both kinds of field give a number, they must agree.
        let agree = |short: usize, missing: usize, wide: usize| short == missing || short == wide;
        let agree = agree(count, usize::from(u16::MAX), wide_count)
            && agree(size, ELSEWHERE, wide_size)
            && agree(start, ELSEWHERE, wide_start);
        if !marked || !one_file || !in_place || !agree || wide(24)? != wide_count {
            return None;
        }
        (count, size, start, list_end) = (wide_count, wide_size, wide_start, record);
    }
    let fits = (1..=MAX_ENTRIES).contains(&count)
        && size <= MAX_DIRECTORY
        && start.checked_add(size)? == list_end;
    fits.then_some((start, list_end, count))
}

/// Reads an entry's extra fields: fills in the numbers it keeps in its 64-bit field, in their
/// fixed order, and returns its name in UTF-8 if it has a separate one.
fn read_extra<'a, const N: usize>(
    extra: &'a [u8],
    name: &[u8],
    numbers: [&mut usize; N],
) -> Option<Option<&'a str>> {
    const WIDE: usize = 1;
    const UTF8_NAME: usize = 0x7075;
    let (mut wide, mut utf8_name) = (None, None);
    let mut rest = extra;
    while !rest.is_empty() {
        let (kind, size) = (u16_at(rest, 0)?, u16_at(rest, 2)?);
        let data = rest.get(4..4 + size)?;
        // Twice would be ambiguous.
        let again = match kind {
            WIDE => wide.replace(data).is_some(),
            UTF8_NAME => {
                // It says which name it stands for, so that it can't outlive a rename.
                let current =
                    data.first() == Some(&1) && u32_at(data, 1)? == crc32fast::hash(name) as usize;
                let text = str::from_utf8(data.get(5..)?).ok().filter(|_| current)?;
                // A name that's already UTF-8 has no use for a different one.
                if str::from_utf8(name).is_ok_and(|name| name != text) {
                    return None;
                }
                utf8_name.replace(text).is_some()
            }
            _ => false,
        };
        if again {
            return None;
        }
        rest = &rest[4 + size..];
    }
    let mut at = 0;
    for number in numbers {
        if *number == ELSEWHERE {
            *number = u64_at(wide?, at)?;
            at += 8;
        }
    }
    Some(utf8_name)
}

/// The zip's list of contents, which is at the end. Returns where it starts too.
fn directory(bytes: &[u8]) -> Option<(Vec<Record<'_>>, usize)> {
    let (start, end, count) = directory_place(bytes)?;
    if !bytes.starts_with(b"PK\x03\x04") {
        return None;
    }
    let mut at = start;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        if at + 46 > end || !bytes[at..].starts_with(b"PK\x01\x02") {
            return None;
        }
        let (name, extra, note) = (
            u16_at(bytes, at + 28)?,
            u16_at(bytes, at + 30)?,
            u16_at(bytes, at + 32)?,
        );
        let (mut packed, mut size, mut header) = (
            u32_at(bytes, at + 20)?,
            u32_at(bytes, at + 24)?,
            u32_at(bytes, at + 42)?,
        );
        let extras = bytes.get(at + 46 + name..at + 46 + name + extra)?;
        let utf8_name = read_extra(
            extras,
            bytes.get(at + 46..at + 46 + name)?,
            [&mut size, &mut packed, &mut header],
        )?;
        records.push(Record {
            name: bytes.get(at + 46..at + 46 + name)?,
            utf8_name,
            version: bytes[at + 6],
            made_on_unix: bytes[at + 5] == 3,
            flags: u16_at(bytes, at + 8)?,
            method: u16_at(bytes, at + 10)?,
            crc: u32_at(bytes, at + 16)? as u32,
            packed,
            size,
            attributes: u32_at(bytes, at + 38)?,
            header,
        });
        at += 46 + name + extra + note;
    }
    (at == end).then_some((records, start))
}

/// Version 6.3 of the format, times ten.
const NEWEST_VERSION: u8 = 63;
/// The sizes and checksum follow the data instead of coming before it.
const TRAILER: usize = 1 << 3;
/// Encrypted, a patch for another file, strongly encrypted.
const UNREADABLE: usize = 1 | 1 << 5 | 1 << 6;

/// Where an entry's data starts. A zip describes each entry twice: in its list of contents, and
/// just before the data. Programs differ in which they believe, so the two must agree, and
/// nothing may be hidden between this entry and `next`.
fn data_start(bytes: &[u8], record: &Record<'_>, next: usize) -> Option<usize> {
    let header = bytes.get(record.header..next)?;
    let (name, extra) = (u16_at(header, 26)?, u16_at(header, 28)?);
    let start = 30 + name + extra;
    let after = header.get(start.checked_add(record.packed)?..)?;
    let same = header.starts_with(b"PK\x03\x04")
        && header[4] <= NEWEST_VERSION
        && header.get(30..30 + name)? == record.name
        && u16_at(header, 6)? == record.flags
        && u16_at(header, 8)? == record.method;
    let (mut packed, mut size) = (u32_at(header, 18)?, u32_at(header, 22)?);
    let trailer = record.flags & TRAILER != 0;
    let own_name = read_extra(
        header.get(30 + name..start)?,
        record.name,
        [&mut size, &mut packed],
    )?;
    // Only one of the two places may have it, but not with something else.
    let same_name = own_name.is_none() || own_name == record.utf8_name;
    let early = (u32_at(header, 14)?, packed, size);
    let facts = (record.crc as usize, record.packed, record.size);
    // When the numbers follow the data, programs leave out some or all of the early ones.
    let agrees = |early: usize, fact: usize| early == fact || (trailer && early == 0);
    let agree = agrees(early.0, facts.0) && agrees(early.1, facts.1) && agrees(early.2, facts.2);

    let short = |at| {
        Some((
            u32_at(after, at)?,
            u32_at(after, at + 4)?,
            u32_at(after, at + 8)?,
        ))
    };
    let long = |at| {
        Some((
            u32_at(after, at)?,
            u64_at(after, at + 4)?,
            u64_at(after, at + 12)?,
        ))
    };
    // With or without a mark at the start.
    let marked = after.starts_with(b"PK\x07\x08");
    let ends = match after.len() {
        0 => !trailer,
        12 => trailer && short(0) == Some(facts),
        16 => trailer && marked && short(4) == Some(facts),
        20 => trailer && long(0) == Some(facts),
        24 => trailer && marked && long(4) == Some(facts),
        _ => false,
    };
    (same && same_name && agree && ends).then_some(record.header + start)
}

impl<'a> Package<'a> {
    pub(crate) fn open(bytes: &'a [u8]) -> Result<Self> {
        need(bytes.len() <= MODEL.packed, "it is larger than 256 MiB")?;
        Self::open_within(bytes, &MODEL)
    }

    pub fn open_within(bytes: &'a [u8], limits: &PackageLimits) -> Result<Self> {
        need(bytes.len() <= limits.packed, "it is too large")?;
        let (records, directory) = directory(bytes).ok_or(bad(DAMAGED))?;
        let mut starts: Vec<_> = records
            .iter()
            .map(|record| record.header)
            .chain([directory])
            .collect();
        starts.sort_unstable();
        need(starts[0] == 0, DAMAGED)?;

        let (mut entries, mut names, mut total) = (BTreeMap::new(), HashSet::new(), 0);
        for record in records {
            // Names should be UTF-8. An old-style accented name only loses its accents, unless
            // it's given in UTF-8 too. Other programs may use either, so both must be harmless.
            let plain = String::from_utf8_lossy(record.name);
            let name = record.utf8_name.unwrap_or(&plain);
            let folder = name.ends_with('/');
            need(plain.ends_with('/') == folder, DAMAGED)?;
            let [plain, name] =
                [&plain, name].map(|name| part_name(Some(name.strip_suffix('/').unwrap_or(name))));
            let (plain, name) = (plain?, name?);
            // Windows and macOS ignore case, so names that differ only in that are ambiguous.
            // Going back and forth also makes ß and ss the same.
            let caseless = name.to_lowercase().to_uppercase().to_lowercase();
            need(names.insert(caseless), "it contains the same file twice")?;
            let kind = if record.made_on_unix {
                record.attributes >> 28
            } else {
                0
            };
            let readable = record.flags & UNREADABLE == 0 && record.version <= NEWEST_VERSION;
            let link = !matches!(kind, 0 | 4 | 8) || record.attributes & 0x400 != 0;
            need(
                readable && !link && matches!(record.method, 0 | 8),
                "it is packed in an unsupported way",
            )?;
            need(folder == (kind == 4) || kind == 0, DAMAGED)?;
            // An entry may not reach into the next one: that's how one small block of data can
            // pretend to be many large files.
            let next = starts[starts
                .partition_point(|start| *start <= record.header)
                .min(starts.len() - 1)];
            let start = data_start(bytes, &record, next).ok_or(bad(DAMAGED))?;
            if folder {
                need(record.size == 0, DAMAGED)?;
                continue;
            }
            let allowed = |name: &str| {
                let sliced = name.rsplit_once('.').is_some_and(|(_, end)| end == "gcode");
                !is_executable(name) || limits.sliced && sliced
            };
            need(
                allowed(name) && allowed(plain),
                "it contains a program or sliced file, so it isn't an editable model",
            )?;
            let plausible = record.size <= record.packed.saturating_mul(256).max(512 * 1024);
            need(record.size <= limits.part && plausible, TOO_LARGE)?;
            total += record.size;
            need(total <= limits.unpacked, TOO_LARGE)?;
            let compressed = record.method == 8;
            let entry = Entry {
                compressed,
                crc: record.crc,
                start,
                packed: record.packed,
                size: record.size,
            };
            entries.insert(name.to_owned(), entry);
        }
        Ok(Self {
            bytes,
            entries,
            used: BTreeSet::new(),
        })
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn read(&mut self, name: &str, limit: usize) -> Result<Vec<u8>> {
        let entry = self.entries.get(name).ok_or(bad(MISSING))?;
        need(entry.size <= limit, TOO_LARGE)?;
        let packed = &self.bytes[entry.start..entry.start + entry.packed];
        let mut data = Vec::new();
        if entry.compressed {
            // One byte more than promised, so a file that lies about its size is noticed.
            let unpacked = DeflateDecoder::new(packed)
                .take(entry.size as u64 + 1)
                .read_to_end(&mut data);
            unpacked.map_err(|_| bad(DAMAGED))?;
        } else {
            data.extend_from_slice(packed);
        }
        need(
            data.len() == entry.size && crc32fast::hash(&data) == entry.crc,
            DAMAGED,
        )?;
        self.used.insert(name.to_owned());
        Ok(data)
    }

    pub(crate) fn read_model(&mut self, name: &str) -> Result<Vec<u8>> {
        self.read(name, MAX_PART)
    }

    /// What nothing asked for, in name order.
    pub(crate) fn unused(&self) -> Vec<String> {
        self.entries
            .keys()
            .filter(|name| !self.used.contains(*name))
            .cloned()
            .collect()
    }

    /// Checks every link between parts, and finds the main model. Also says whether the package
    /// had no links of its own, so the usual place was used.
    pub(crate) fn find_model(&mut self) -> Result<(String, bool)> {
        const TYPES: &str = "[Content_Types].xml";
        if self.contains(TYPES) {
            let text = self.read(TYPES, MAX_CONFIG)?;
            let types = xml::parse(&text)?;
            need(
                types.root_element().has_tag_name((CONTENT_TYPES, "Types")),
                DAMAGED,
            )?;
            for item in xml::children(types.root_element()) {
                if item.has_tag_name((CONTENT_TYPES, "Override")) {
                    need(self.contains(link(item.attribute("PartName"))?), MISSING)?;
                }
            }
        }
        const ROOT: &str = "_rels/.rels";
        let mut model = None;
        let lists: Vec<_> = self
            .entries
            .keys()
            .filter(|name| name.ends_with(".rels"))
            .cloned()
            .collect();
        for list in lists {
            let text = self.read(&list, MAX_CONFIG)?;
            let links = xml::parse(&text)?;
            need(
                links
                    .root_element()
                    .has_tag_name((RELATIONSHIPS, "Relationships")),
                DAMAGED,
            )?;
            // `3D/_rels/part.model.rels` holds the links of `3D/part.model`.
            let folder = if list == ROOT {
                ""
            } else {
                let (path, file) = list.rsplit_once('/').ok_or(bad(MISSING))?;
                let folder = path
                    .strip_suffix("_rels")
                    .filter(|folder| folder.is_empty() || folder.ends_with('/'));
                let folder = folder.ok_or(bad(MISSING))?;
                let source = file
                    .strip_suffix(".rels")
                    .filter(|source| !source.is_empty())
                    .ok_or(bad(MISSING))?;
                need(self.contains(&format!("{folder}{source}")), MISSING)?;
                folder
            };
            let mut ids = HashSet::new();
            for item in xml::children(links.root_element()) {
                let inside = item
                    .attribute("TargetMode")
                    .is_none_or(|mode| mode == "Internal");
                need(
                    item.has_tag_name((RELATIONSHIPS, "Relationship")) && inside,
                    "it links to something outside itself",
                )?;
                need(ids.insert(xml::identifier(item.attribute("Id"))?), DAMAGED)?;
                let target = item.attribute("Target");
                let mut path = link(target)?.to_owned();
                if !target.is_some_and(|target| target.starts_with('/')) {
                    path = format!("{folder}{path}");
                    part_name(Some(&path))?;
                }
                need(self.contains(&path), MISSING)?;
                if list == ROOT && item.attribute("Type") == Some(MODEL_LINK) {
                    need(
                        model.replace(path).is_none(),
                        "it has more than one main model",
                    )?;
                }
            }
        }
        if self.contains(ROOT) {
            Ok((model.ok_or(bad("it has no main model"))?, false))
        } else {
            need(self.contains(USUAL_MODEL), "it has no main model")?;
            Ok((USUAL_MODEL.to_owned(), true))
        }
    }
}

/// Also catches `print.gcode.zip` and the like.
fn is_executable(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let known = |ending: &str| EXECUTABLE.contains(&ending);
    let Some((stem, ending)) = file.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()) else {
        return false;
    };
    let inner = stem.rsplit('.').next().unwrap_or(stem);
    known(ending) || (matches!(ending, "gz" | "bz2" | "xz" | "zip") && known(inner))
}
