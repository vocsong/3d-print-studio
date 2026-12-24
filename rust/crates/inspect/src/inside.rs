//! Whether a place is inside something, and what's straight below it.

use crate::{
    relation::{Point, Triangle},
    surface::Placed,
};
use std::ops::ControlFlow;

/// A little aside, or the line down could follow a side of a triangle.
const ASIDE: [f64; 2] = [1.37e-6, 0.83e-6];

/// How high a triangle is above a place on the bed, and whether it goes around that place
/// counterclockwise. `None` if it isn't there, or stands upright.
fn above(triangle: &Triangle, [x, y]: [f64; 2]) -> Option<(f64, bool)> {
    let [a, b, c] = triangle.map(|corner| [corner[0] - x, corner[1] - y]);
    let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    let shares = [cross(b, c), cross(c, a), cross(a, b)];
    let whole: f64 = shares.iter().sum();
    let there = whole != 0.0 && shares.iter().all(|share| share * whole.signum() > 0.0);
    there.then(|| {
        let heights = (0..3).map(|i| shares[i] / whole * triangle[i][2]);
        (heights.sum(), whole > 0.0)
    })
}

/// Calls `visit` with every surface straight below a place: its triangle, how high it is there, and
/// whether it goes around counterclockwise.
fn below(placed: &Placed, [x, y, z]: Point, mut visit: impl FnMut(u32, f64, bool)) {
    let (x, y) = (x + ASIDE[0], y + ASIDE[1]);
    let low = [x, y, f64::NEG_INFINITY];
    let _ = placed.boxes.meeting(low, [x, y, z], &mut |number| {
        let found = above(&placed.triangles[number as usize], [x, y]);
        if let Some((height, around)) = found.filter(|(height, _)| *height < z) {
            visit(number, height, around);
        }
        ControlFlow::<()>::Continue(())
    });
}

/// How many closed surfaces go around a place. A hollow counts back, so it's 0 in there again. Only
/// triangles that `counts` accepts matter, and all of a closed surface have to.
pub fn turns(placed: &Placed, mirrored: bool, place: Point, counts: impl Fn(u32) -> bool) -> i32 {
    let mut turns = 0;
    below(placed, place, |number, _, around| {
        if counts(number) {
            // One that looks up is left again on the way down.
            turns += if around == mirrored { 1 } else { -1 };
        }
    });
    turns
}

/// How high the next surface below a place is, among those that `counts` accepts.
pub fn next_below(placed: &Placed, place: Point, counts: impl Fn(u32) -> bool) -> Option<f64> {
    let mut highest: Option<f64> = None;
    below(placed, place, |number, height, _| {
        if counts(number) && highest.is_none_or(|known| height > known) {
            highest = Some(height);
        }
    });
    highest
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use studio_mesh::{Mesh, Transform, Unit};
    use studio_reference::repository;

    #[test]
    fn a_hollow_isnt_inside() {
        let cube = repository().join("rust/reference/inputs/cube-binary.stl");
        let cube = Mesh::from_stl(&fs::read(cube).unwrap(), Unit::Millimetre).unwrap();
        let at = |size: f64, at: f64, mirror: f64| {
            let rows = [
                [
                    size * mirror,
                    0.0,
                    0.0,
                    if mirror < 0.0 { at + size } else { at },
                ],
                [0.0, size, 0.0, at],
                [0.0, 0.0, size, at],
            ];
            let place = Transform::new(rows).unwrap();
            Placed::new(&cube, &place).triangles
        };
        // A mirrored one has its faces the other way around, so it's a hollow in the first one.
        let mut all = at(10.0, 0.0, 1.0);
        all.extend(at(4.0, 3.0, -1.0));
        let placed = Placed::with(all);
        let inside = |place: Point| turns(&placed, false, place, |_| true);
        assert_eq!(inside([1.0, 1.0, 1.0]), 1);
        assert_eq!(inside([5.0, 5.0, 1.0]), 1);
        assert_eq!(inside([5.0, 5.0, 5.0]), 0);
        assert_eq!(inside([5.0, 5.0, 8.0]), 1);
        assert_eq!(inside([5.0, 5.0, 11.0]), 0);
        assert_eq!(inside([11.0, 5.0, 5.0]), 0);
        // Without the hollow it would be.
        assert_eq!(
            turns(&placed, false, [5.0, 5.0, 5.0], |number| number < 12),
            1
        );
        let next = |place: Point| next_below(&placed, place, |_| true);
        assert_eq!(next([5.0, 5.0, 5.0]).map(|z| (z * 1e6).round()), Some(3e6));
        assert_eq!(
            next([5.0, 5.0, 20.0]).map(|z| (z * 1e6).round()),
            Some(10e6)
        );
        assert_eq!(next([5.0, 5.0, -1.0]), None);
    }
}
