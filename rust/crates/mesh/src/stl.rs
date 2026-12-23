//! Reads STL files, both the binary and the text kind, and writes the binary kind.

use crate::{MAX_TRIANGLES, Mesh, MeshError, Unit, report::normal};

const HEADER: usize = 84;
const RECORD: usize = 50;
const MAX_LINE: usize = 4096;

impl Mesh {
    pub fn from_stl(bytes: &[u8], unit: Unit) -> Result<Self, MeshError> {
        let corners = match binary_records(bytes) {
            Some(records) => read_binary(records)?,
            // Text never contains a zero byte, so this is a damaged binary file.
            None if bytes.contains(&0) => return Err(MeshError::BadStl),
            None => read_text(bytes)?,
        };
        let scale = unit.in_millimetres();
        let vertices: Vec<_> = corners
            .iter()
            .map(|corner| corner.map(|v| v * scale))
            .collect();
        let triangles: Vec<_> = (0..vertices.len() as u32 / 3)
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect();
        Self::new(&vertices, &triangles)
    }
}

impl Mesh {
    /// A binary STL file in millimetres. Reading it gives back exactly this mesh.
    pub fn to_stl(&self) -> Vec<u8> {
        Self::all_to_stl(std::slice::from_ref(self))
    }

    /// One STL file with all of these in it.
    pub fn all_to_stl(meshes: &[Self]) -> Vec<u8> {
        let count: usize = meshes.iter().map(|mesh| mesh.triangles().len()).sum();
        let mut bytes = Vec::with_capacity(HEADER + count * RECORD);
        bytes.extend(b"Vocs 3D Studio, millimetres");
        bytes.resize(HEADER - 4, 0);
        bytes.extend((count as u32).to_le_bytes());
        for corners in meshes.iter().flat_map(Self::corners) {
            let normal = normal(&corners).map(|value| value as f32);
            let numbers = normal.iter().chain(corners.iter().flatten());
            bytes.extend(numbers.flat_map(|number| number.to_le_bytes()));
            bytes.extend([0; 2]);
        }
        bytes
    }
}

/// The triangle records, if the size matches the count the file gives. The start of the file
/// doesn't help: many binary files begin with "solid", like text ones.
fn binary_records(bytes: &[u8]) -> Option<&[u8]> {
    let count = u32::from_le_bytes(bytes.get(80..HEADER)?.try_into().ok()?);
    let records = &bytes[HEADER..];
    (records.len() as u64 == u64::from(count) * RECORD as u64).then_some(records)
}

fn read_binary(records: &[u8]) -> Result<Vec<[f64; 3]>, MeshError> {
    if records.len() / RECORD > MAX_TRIANGLES {
        return Err(MeshError::TooManyTriangles);
    }
    let number =
        |bytes: &[u8]| f64::from(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
    Ok(records
        .as_chunks::<RECORD>()
        .0
        .iter()
        // Skip the normal: it's often wrong, and the corners' order already gives it.
        .flat_map(|record| record[12..48].as_chunks::<12>().0)
        .map(|corner| [number(corner), number(&corner[4..]), number(&corner[8..])])
        .collect())
}

fn read_text(bytes: &[u8]) -> Result<Vec<[f64; 3]>, MeshError> {
    let mut lines = bytes.split_inclusive(|byte| *byte == b'\n');
    // The words of the next line that isn't blank, or `None` at the end of the file.
    let mut next = || -> Result<Option<Vec<&str>>, MeshError> {
        for line in lines.by_ref() {
            let text = str::from_utf8(line).map_err(|_| MeshError::BadStl)?;
            if !text.is_ascii() || text.len() > MAX_LINE {
                return Err(MeshError::BadStl);
            }
            let words: Vec<_> = text
                .split(is_space)
                .filter(|word| !word.is_empty())
                .collect();
            if !words.is_empty() {
                return Ok(Some(words));
            }
        }
        Ok(None)
    };

    if next()?.is_none_or(|words| words[0] != "solid") {
        return Err(MeshError::BadStl);
    }
    let mut corners = Vec::new();
    while let Some(words) = next()? {
        match words[..] {
            ["facet", "normal", _, _, _] => {}
            // Anything after the end means the file isn't what it seems.
            ["endsolid", ..] if next()?.is_none() => return Ok(corners),
            _ => return Err(MeshError::BadStl),
        }
        if corners.len() == MAX_TRIANGLES * 3 {
            return Err(MeshError::TooManyTriangles);
        }
        if next()?.as_deref() != Some(&["outer", "loop"]) {
            return Err(MeshError::BadStl);
        }
        for _ in 0..3 {
            let words = next()?.unwrap_or_default();
            let ["vertex", x, y, z] = words[..] else {
                return Err(MeshError::BadStl);
            };
            let number = |text: &str| text.parse::<f64>().map_err(|_| MeshError::BadStl);
            corners.push([number(x)?, number(y)?, number(z)?]);
        }
        if next()?.as_deref() != Some(&["endloop"]) || next()?.as_deref() != Some(&["endfacet"]) {
            return Err(MeshError::BadStl);
        }
    }
    Err(MeshError::BadStl)
}

/// The same separators as Python: the usual ones, and a few old control characters.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r' | '\x1c'..='\x1f')
}
