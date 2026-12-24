//! Which other files a program for Windows needs. It doesn't start without all of them.

use std::collections::BTreeSet;

fn number<const N: usize>(file: &[u8], at: usize) -> Option<[u8; N]> {
    file.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn small(file: &[u8], at: usize) -> Option<usize> {
    number(file, at).map(|bytes| usize::from(u16::from_le_bytes(bytes)))
}

fn large(file: &[u8], at: usize) -> Option<usize> {
    number(file, at).map(|bytes| u32::from_le_bytes(bytes) as usize)
}

/// Where the parts of a program are in its file, and where they go in memory.
struct Section {
    memory: usize,
    size: usize,
    file: usize,
}

/// The names of the libraries that a 64-bit program or library names, in small letters. `None` if
/// it's something else.
pub fn needed(file: &[u8]) -> Option<BTreeSet<String>> {
    /// Entries of the table that says where other tables are, how long theirs are, and where in
    /// one the name is.
    const TABLES: [(usize, usize, usize); 2] = [(1, 20, 12), (13, 32, 4)];
    let head = large(file, 0x3C)?;
    if file.get(head..head + 4)? != b"PE\0\0" {
        return None;
    }
    let (sections, options) = (small(file, head + 6)?, head + 24);
    if small(file, options)? != 0x20B {
        return None;
    }
    let first = options + small(file, head + 20)?;
    let sections = (0..sections).map(|n| {
        let at = first + 40 * n;
        Some(Section {
            memory: large(file, at + 12)?,
            size: large(file, at + 16)?,
            file: large(file, at + 20)?,
        })
    });
    let sections: Vec<Section> = sections.collect::<Option<_>>()?;
    let find = |memory: usize| {
        let inside = |s: &&Section| (s.memory..s.memory + s.size).contains(&memory);
        let section = sections.iter().find(inside)?;
        Some(memory - section.memory + section.file)
    };
    let mut names = BTreeSet::new();
    let count = large(file, options + 108)?;
    for (table, long, name) in TABLES {
        let place = if table < count {
            large(file, options + 112 + 8 * table)?
        } else {
            0
        };
        if place == 0 {
            continue;
        }
        let mut at = find(place)?;
        loop {
            let name = large(file, at + name)?;
            if name == 0 {
                break;
            }
            let text = file.get(find(name)?..)?;
            let end = text.iter().position(|byte| *byte == 0)?;
            names.insert(str::from_utf8(&text[..end]).ok()?.to_lowercase());
            at += long;
        }
    }
    Some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_programs_have_an_answer() {
        assert_eq!(needed(b""), None);
        assert_eq!(needed(&[0; 5000]), None);
        assert_eq!(needed(b"MZ, but nothing else that makes sense"), None);
    }

    #[cfg(windows)]
    #[test]
    fn it_reads_what_this_program_needs() {
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let names = needed(&me).unwrap();
        assert!(names.contains("kernel32.dll"), "{names:?}");
        // Wherever it breaks off, it has an answer or none, and never crashes.
        for end in (0..me.len().min(200_000)).step_by(97) {
            let _ = needed(&me[..end]);
        }
    }
}
