//! Studio's icon: a cube that's being printed, layer by layer. It's drawn here, so it can be made in
//! every size, and nobody else has rights to it.

use crate::Problem;
use image::{ImageEncoder as _, Rgba, RgbaImage, codecs::png::PngEncoder};
use std::{fs, path::Path};

/// The sizes that Windows wants in one file.
const WINDOWS: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// The names that a Mac has for sizes. Some are for screens with twice as many points.
const MAC: [(&[u8; 4], u32); 7] = [
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic13", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
];

type Point = [f64; 2];
type Colour = [f64; 3];

const ABOVE: Colour = [30.0, 44.0, 41.0];
const BELOW: Colour = [15.0, 22.0, 21.0];
const TOP: Colour = [164.0, 237.0, 205.0];
const LEFT: Colour = [86.0, 166.0, 134.0];
const RIGHT: Colour = [52.0, 112.0, 90.0];

fn mix(a: Colour, b: Colour, share: f64) -> Colour {
    [0, 1, 2].map(|n| a[n] + (b[n] - a[n]) * share)
}

/// Where a point is in a slanted box: along each side, from 0 to 1.
fn within(point: Point, corner: Point, right: Point, down: Point) -> Option<Point> {
    let (x, y) = (point[0] - corner[0], point[1] - corner[1]);
    let (r, d) = (
        [right[0] - corner[0], right[1] - corner[1]],
        [down[0] - corner[0], down[1] - corner[1]],
    );
    let area = r[0] * d[1] - r[1] * d[0];
    let along = [(x * d[1] - y * d[0]) / area, (r[0] * y - r[1] * x) / area];
    along
        .iter()
        .all(|part| (0.0..=1.0).contains(part))
        .then_some(along)
}

/// The colour at a point of a square that's 1 wide. `None` outside its rounded corners.
fn colour(point: Point, layers: f64) -> Option<Colour> {
    const ROUND: f64 = 0.22;
    let beyond = point.map(|part| (ROUND - part).max(part - (1.0 - ROUND)).max(0.0));
    if beyond[0].hypot(beyond[1]) > ROUND {
        return None;
    }
    // A cube seen from a corner.
    let (middle, tall) = ([0.5, 0.52], 0.33);
    let wide = tall * 3f64.sqrt() / 2.0;
    let at = |x: f64, y: f64| [middle[0] + x * wide, middle[1] + y * tall];
    let back = mix(ABOVE, BELOW, point[1]);
    if within(point, at(0.0, -1.0), at(1.0, -0.5), at(-1.0, -0.5)).is_some() {
        return Some(TOP);
    }
    for (corner, right, down, side) in [
        (at(-1.0, -0.5), at(0.0, 0.0), at(-1.0, 0.5), LEFT),
        (at(0.0, 0.0), at(1.0, -0.5), at(0.0, 1.0), RIGHT),
    ] {
        if let Some([_, deep]) = within(point, corner, right, down) {
            // Between two layers there's a line.
            let layer = (deep * layers).fract();
            return Some(if layer < 0.24 {
                mix(side, back, 0.55)
            } else {
                side
            });
        }
    }
    Some(back)
}

fn draw(size: u32) -> RgbaImage {
    /// Each point of the picture is the average of this many, squared.
    const PARTS: u32 = 4;
    // In a small one, more layers would only be a blur.
    let layers = match size {
        0..=24 => 3.0,
        25..=48 => 4.0,
        _ => 6.0,
    };
    RgbaImage::from_fn(size, size, |x, y| {
        let (mut sum, mut inside) = ([0.0; 3], 0.0);
        for n in 0..PARTS * PARTS {
            let place = |at: u32, part: u32| {
                (f64::from(at) + (f64::from(part) + 0.5) / f64::from(PARTS)) / f64::from(size)
            };
            if let Some(found) = colour([place(x, n % PARTS), place(y, n / PARTS)], layers) {
                sum = [0, 1, 2].map(|n| sum[n] + found[n]);
                inside += 1.0;
            }
        }
        let share = f64::max(inside, 1.0);
        let [r, g, b] = sum.map(|part| (part / share).round() as u8);
        let covered = 255.0 * inside / f64::from(PARTS * PARTS);
        Rgba([r, g, b, covered.round() as u8])
    })
}

fn png(size: u32) -> Result<Vec<u8>, Problem> {
    let (picture, mut file) = (draw(size), Vec::new());
    PngEncoder::new(&mut file).write_image(
        &picture,
        size,
        size,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(file)
}

fn windows() -> Result<Vec<u8>, Problem> {
    let mut file = vec![0, 0, 1, 0, WINDOWS.len() as u8, 0];
    let mut pictures = Vec::new();
    for size in WINDOWS {
        let picture = png(size)?;
        // 256 doesn't fit in a byte, so there it's 0.
        let short = (size % 256) as u8;
        file.extend([short, short, 0, 0, 1, 0, 32, 0]);
        file.extend((picture.len() as u32).to_le_bytes());
        let place = 6 + 16 * WINDOWS.len() + pictures.len();
        file.extend((place as u32).to_le_bytes());
        pictures.extend(picture);
    }
    file.extend(pictures);
    Ok(file)
}

fn mac() -> Result<Vec<u8>, Problem> {
    let mut parts = Vec::new();
    for (name, size) in MAC {
        let picture = png(size)?;
        parts.extend(name);
        parts.extend((picture.len() as u32 + 8).to_be_bytes());
        parts.extend(picture);
    }
    let mut file = b"icns".to_vec();
    file.extend((parts.len() as u32 + 8).to_be_bytes());
    file.extend(parts);
    Ok(file)
}

/// Writes the icon in every form that Studio needs.
pub fn write(folder: &Path) -> Result<(), Problem> {
    fs::create_dir_all(folder)?;
    fs::write(folder.join("window.png"), png(256)?)?;
    fs::write(folder.join("windows.ico"), windows()?)?;
    fs::write(folder.join("mac.icns"), mac()?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files that the app uses are the ones that this draws.
    #[test]
    fn the_icon_is_up_to_date() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/icon");
        let window = image::load_from_memory(&fs::read(folder.join("window.png")).unwrap());
        assert_eq!(window.unwrap().into_rgba8(), draw(256));
        // Both others have the same pictures in them, after a short list.
        let ico = fs::read(folder.join("windows.ico")).unwrap();
        assert_eq!(ico[..6], [0, 0, 1, 0, WINDOWS.len() as u8, 0]);
        for (n, size) in WINDOWS.into_iter().enumerate() {
            let number = |at: usize| {
                let at = 6 + 16 * n + at;
                u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize
            };
            let (long, place) = (number(8), number(12));
            let picture = image::load_from_memory(&ico[place..place + long]).unwrap();
            assert_eq!(picture.into_rgba8(), draw(size), "{size}");
        }
        let icns = fs::read(folder.join("mac.icns")).unwrap();
        assert!(icns.starts_with(b"icns"));
        let mut rest = &icns[8..];
        for (name, size) in MAC {
            let long = u32::from_be_bytes(rest[4..8].try_into().unwrap()) as usize;
            assert_eq!(&rest[..4], name);
            let picture = image::load_from_memory(&rest[8..long]).unwrap();
            assert_eq!(picture.into_rgba8(), draw(size), "{size}");
            rest = &rest[long..];
        }
        assert!(rest.is_empty());
    }
}
