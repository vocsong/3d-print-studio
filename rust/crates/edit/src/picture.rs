//! Turns a photo or a drawing into rows of blocks.

use crate::{EditError, MAX_ROWS, Result, need};
use image::{DynamicImage, ImageDecoder as _, ImageReader};
use std::io::Cursor;

pub const MAX_PICTURE_BYTES: usize = 5 * 1024 * 1024;
const MAX_PIXELS: u64 = 16_000_000;
/// Much finer than the blocks, so it's quick to try other settings.
const KEPT: usize = 512;

/// How dark each spot of a picture is.
#[derive(Debug, Clone, PartialEq)]
pub struct Shades {
    width: usize,
    height: usize,
    /// From 0 for black to 255 for white or see-through, starting at the top left.
    values: Vec<f32>,
}

impl Shades {
    /// Reads a PNG or JPEG file.
    pub fn read(file: &[u8]) -> Result<Self> {
        need(
            file.len() <= MAX_PICTURE_BYTES,
            "The picture can be up to 5 MiB.",
        )?;
        let unusable = || EditError::new("Studio can't read that picture. Use a PNG or JPEG file.");
        let reader = ImageReader::new(Cursor::new(file)).with_guessed_format();
        let decoder = reader.map_err(|_| unusable())?.into_decoder();
        let mut decoder = decoder.map_err(|_| unusable())?;
        let (width, height) = decoder.dimensions();
        need(
            u64::from(width) * u64::from(height) <= MAX_PIXELS,
            "The picture can have up to 16 million pixels.",
        )?;
        // Phones save photos sideways, with a note about which way is up.
        let way_up = decoder.orientation().map_err(|_| unusable())?;
        let mut image = DynamicImage::from_decoder(decoder).map_err(|_| unusable())?;
        image.apply_orientation(way_up);
        let pixels = image.into_rgba8();
        let (width, height) = (pixels.width() as usize, pixels.height() as usize);
        need(width > 0 && height > 0, "The picture is empty.")?;
        let shade = |[red, green, blue, solid]: [u8; 4]| {
            let [red, green, blue, solid] = [red, green, blue, solid].map(f32::from);
            let light = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
            255.0 + (light - 255.0) * (solid / 255.0)
        };
        let values = pixels.pixels().map(|pixel| shade(pixel.0)).collect();
        let whole = Self {
            width,
            height,
            values,
        };
        Ok(whole.shrunk(KEPT))
    }

    /// The same picture with neither side longer than `longest`. Never makes it larger.
    fn shrunk(&self, longest: usize) -> Self {
        let largest = self.width.max(self.height);
        if largest <= longest {
            return self.clone();
        }
        let size = |side: usize| {
            let side = side as f64 * longest as f64 / largest as f64;
            (side.round() as usize).max(1)
        };
        let (width, height) = (size(self.width), size(self.height));
        // How much of each old pixel is in each new one.
        let shares = |old: usize, new: usize| -> Vec<Vec<(usize, f32)>> {
            let step = old as f64 / new as f64;
            let share = |number: usize| {
                let (from, to) = (number as f64 * step, (number + 1) as f64 * step);
                (from as usize..(to.ceil() as usize).min(old))
                    .map(|pixel| {
                        let inside = to.min((pixel + 1) as f64) - from.max(pixel as f64);
                        (pixel, (inside / step) as f32)
                    })
                    .collect()
            };
            (0..new).map(share).collect()
        };
        let (across, down) = (shares(self.width, width), shares(self.height, height));
        let mut values = Vec::with_capacity(width * height);
        for rows in &down {
            for columns in &across {
                let row = |row: usize| -> f32 {
                    let row = &self.values[row * self.width..][..self.width];
                    columns
                        .iter()
                        .map(|(column, part)| row[*column] * part)
                        .sum()
                };
                values.push(rows.iter().map(|(number, part)| row(*number) * part).sum());
            }
        }
        Self {
            width,
            height,
            values,
        }
    }

    /// Makes a block of everything darker than `darkness`, or of everything else if `inverted`.
    /// `longest` is the number of blocks along the longer side.
    pub fn rows(&self, longest: usize, darkness: u8, inverted: bool) -> Vec<Vec<bool>> {
        let small = self.shrunk(longest.clamp(1, MAX_ROWS));
        let block = |shade: &f32| (*shade < f32::from(darkness)) != inverted;
        let rows = small.values.chunks(small.width);
        rows.map(|row| row.iter().map(block).collect()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    fn file(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let image = RgbaImage::from_fn(width, height, |x, y| Rgba(pixel(x, y)));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn drawn(rows: &[Vec<bool>]) -> Vec<String> {
        let row = |row: &Vec<bool>| row.iter().map(|on| if *on { '#' } else { '.' }).collect();
        rows.iter().map(row).collect()
    }

    #[test]
    fn dark_and_solid_spots_become_blocks() {
        let picture = file(4, 2, |x, y| match (x, y) {
            (0, _) => [0, 0, 0, 255],
            (1, 0) => [0, 0, 0, 90],
            // Green looks lighter than blue.
            (2, _) => [0, 0, 255, 255],
            (3, 1) => [0, 255, 0, 255],
            _ => [255, 255, 255, 255],
        });
        let shades = Shades::read(&picture).unwrap();
        assert_eq!(drawn(&shades.rows(64, 128, false)), ["#.#.", "#.#."]);
        assert_eq!(drawn(&shades.rows(64, 128, true)), [".#.#", ".#.#"]);
        assert_eq!(drawn(&shades.rows(64, 190, false)), ["###.", "#.##"]);
    }

    #[test]
    fn a_large_picture_is_averaged_down() {
        // Left half black, right half white, with a thin line that's lost in between.
        let picture = file(900, 300, |x, y| match (x, y) {
            (600, _) => [0, 0, 0, 255],
            (0..450, _) => [10, 10, 10, 255],
            _ => [250, 250, 250, 255],
        });
        let shades = Shades::read(&picture).unwrap();
        assert_eq!((shades.width, shades.height), (512, 171));
        let rows = shades.rows(6, 128, false);
        assert_eq!(drawn(&rows), ["###...", "###..."]);
        let all: f32 = shades.values.iter().sum::<f32>() / shades.values.len() as f32;
        assert!((all - 129.7).abs() < 0.5, "{all}");
        // Even a very flat picture keeps one row.
        let line = Shades::read(&file(1000, 3, |_, _| [0, 0, 0, 255])).unwrap();
        assert_eq!(drawn(&line.rows(10, 128, false)), ["##########"]);
    }

    #[test]
    fn a_photo_is_turned_the_right_way_up() {
        // The JPEG format's note for "turn this a quarter to the right".
        let image = image::RgbImage::from_fn(16, 8, |x, _| {
            image::Rgb(if x < 8 { [0; 3] } else { [255; 3] })
        });
        let mut plain = Cursor::new(Vec::new());
        image.write_to(&mut plain, ImageFormat::Jpeg).unwrap();
        let plain = plain.into_inner();
        assert_eq!(
            drawn(&Shades::read(&plain).unwrap().rows(4, 128, false))[0],
            "##.."
        );
        let note = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut turned = plain[..2].to_vec();
        turned.extend([0xFF, 0xE1]);
        turned.extend((note.len() as u16 + 2).to_be_bytes());
        turned.extend(note);
        turned.extend(&plain[2..]);
        let rows = Shades::read(&turned).unwrap().rows(4, 128, false);
        assert_eq!(drawn(&rows), ["##", "##", "..", ".."]);
    }

    #[test]
    fn other_files_are_refused() {
        let reason = |file: &[u8]| Shades::read(file).unwrap_err().to_string();
        assert!(reason(b"").contains("PNG or JPEG"));
        assert!(reason(b"GIF89a\x01\0\x01\0").contains("PNG or JPEG"));
        let whole = file(8, 8, |_, _| [0, 0, 0, 255]);
        assert!(reason(&whole[..whole.len() / 2]).contains("PNG or JPEG"));
        assert!(reason(&vec![0; MAX_PICTURE_BYTES + 1]).contains("5 MiB"));
        // It says it's enormous. The rest is never read.
        let mut large = whole;
        large[16..24].copy_from_slice(&[0, 0, 0x40, 0, 0, 0, 0x40, 0]);
        let fixed = crc(&large[12..29]);
        large[29..33].copy_from_slice(&fixed);
        assert!(reason(&large).contains("16 million"), "{}", reason(&large));
    }

    /// The checksum PNG puts after each of its parts.
    fn crc(bytes: &[u8]) -> [u8; 4] {
        let mut value = !0u32;
        for byte in bytes {
            value ^= u32::from(*byte);
            for _ in 0..8 {
                value = value >> 1 ^ (0xEDB8_8320 & (value & 1).wrapping_neg());
            }
        }
        (!value).to_be_bytes()
    }
}
