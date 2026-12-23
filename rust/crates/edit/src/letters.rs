//! Text and simple pictures made of square blocks.

use crate::{
    EditError, Result,
    build::{block, join},
    need,
};
use studio_manifold::Solid;

pub const MAX_LETTERS: usize = 32;
pub const MAX_ROWS: usize = 64;
pub const MAX_BLOCKS: usize = 1500;

/// Seven rows from the top, five blocks wide. Each number is a row, with the left block first.
const LETTERS: [(char, [u8; 7]); 41] = [
    ('A', [14, 17, 17, 31, 17, 17, 17]),
    ('B', [30, 17, 17, 30, 17, 17, 30]),
    ('C', [14, 17, 16, 16, 16, 17, 14]),
    ('D', [30, 17, 17, 17, 17, 17, 30]),
    ('E', [31, 16, 16, 30, 16, 16, 31]),
    ('F', [31, 16, 16, 30, 16, 16, 16]),
    ('G', [14, 17, 16, 23, 17, 17, 14]),
    ('H', [17, 17, 17, 31, 17, 17, 17]),
    ('I', [31, 4, 4, 4, 4, 4, 31]),
    ('J', [7, 2, 2, 2, 18, 18, 12]),
    ('K', [17, 18, 20, 24, 20, 18, 17]),
    ('L', [16, 16, 16, 16, 16, 16, 31]),
    ('M', [17, 27, 21, 21, 17, 17, 17]),
    ('N', [17, 25, 21, 19, 17, 17, 17]),
    ('O', [14, 17, 17, 17, 17, 17, 14]),
    ('P', [30, 17, 17, 30, 16, 16, 16]),
    ('Q', [14, 17, 17, 17, 21, 18, 13]),
    ('R', [30, 17, 17, 30, 20, 18, 17]),
    ('S', [15, 16, 16, 14, 1, 1, 30]),
    ('T', [31, 4, 4, 4, 4, 4, 4]),
    ('U', [17, 17, 17, 17, 17, 17, 14]),
    ('V', [17, 17, 17, 17, 17, 10, 4]),
    ('W', [17, 17, 17, 21, 21, 27, 17]),
    ('X', [17, 17, 10, 4, 10, 17, 17]),
    ('Y', [17, 17, 10, 4, 4, 4, 4]),
    ('Z', [31, 1, 2, 4, 8, 16, 31]),
    ('0', [14, 17, 19, 21, 25, 17, 14]),
    ('1', [4, 12, 4, 4, 4, 4, 14]),
    ('2', [14, 17, 1, 2, 4, 8, 31]),
    ('3', [30, 1, 1, 6, 1, 1, 30]),
    ('4', [2, 6, 10, 18, 31, 2, 2]),
    ('5', [31, 16, 16, 30, 1, 1, 30]),
    ('6', [14, 16, 16, 30, 17, 17, 14]),
    ('7', [31, 1, 2, 4, 8, 8, 8]),
    ('8', [14, 17, 17, 14, 17, 17, 14]),
    ('9', [14, 17, 17, 15, 1, 1, 14]),
    (' ', [0; 7]),
    ('-', [0, 0, 0, 31, 0, 0, 0]),
    ('.', [0, 0, 0, 0, 0, 6, 6]),
    ('_', [0, 0, 0, 0, 0, 0, 31]),
    ('+', [0, 4, 4, 31, 4, 4, 0]),
];

/// Rows of blocks, from the top. True means there's a block.
pub type Rows = Vec<Vec<bool>>;

pub fn text(text: &str) -> Result<Rows> {
    let count = text.chars().count();
    need((1..=MAX_LETTERS).contains(&count), "Use 1 to 32 letters.")?;
    let mut rows = vec![Vec::new(); 7];
    for (position, letter) in text.chars().enumerate() {
        let letter = letter.to_ascii_uppercase();
        let shape = LETTERS.iter().find(|(known, _)| *known == letter);
        let (_, shape) = shape.ok_or_else(|| {
            EditError::new("Use letters A to Z, numbers, spaces, and . _ - or +.")
        })?;
        for (row, bits) in rows.iter_mut().zip(shape) {
            if position > 0 {
                row.push(false);
            }
            row.extend((0..5).rev().map(|bit| bits >> bit & 1 == 1));
        }
    }
    Ok(rows)
}

/// Reads rows of `1` and `0`.
pub fn picture(lines: &[String]) -> Result<Rows> {
    let width = lines.first().map_or(0, String::len);
    need(
        (1..=MAX_ROWS).contains(&lines.len()) && (1..=MAX_ROWS).contains(&width),
        "The picture can be up to 64 blocks wide and high.",
    )?;
    need(
        lines.iter().all(|line| line.len() == width),
        "Every row needs the same number of blocks.",
    )?;
    need(
        lines
            .iter()
            .all(|line| line.bytes().all(|b| matches!(b, b'0' | b'1'))),
        "Use only 0 and 1.",
    )?;
    let row = |line: &String| line.bytes().map(|byte| byte == b'1').collect();
    Ok(lines.iter().map(row).collect())
}

/// Blocks of this size and thickness, with the bottom left one at `corner`.
pub fn blocks(rows: &Rows, size: f64, thick: f64, corner: [f64; 3]) -> Result<Solid> {
    let count = rows.iter().flatten().filter(|block| **block).count();
    need(count > 0, "There's nothing to make.")?;
    need(count <= MAX_BLOCKS, "Use up to 1,500 blocks.")?;
    // Blocks reach a little into the next ones, so ones that only touch at a corner hold together.
    let more = size * 0.04;
    let mut solids = Vec::new();
    for (up, row) in rows.iter().rev().enumerate() {
        let mut across = 0;
        while across < row.len() {
            let run = row[across..].iter().take_while(|block| **block).count();
            if run > 0 {
                let [x, y, z] = corner;
                let at = [x + across as f64 * size, y + up as f64 * size, z];
                solids.push(block(at, [run as f64 * size + more, size + more, thick])?);
            }
            across += run.max(1);
        }
    }
    join(&solids)
}
