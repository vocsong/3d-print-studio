//! Level faces that look down and have nothing between them and the bed. They'd be printed in the
//! air.

use crate::{boxes::Boxes, surface::Placed};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::ControlFlow};
use studio_mesh::{Mesh, Transform};

/// Something this close to the line straight down counts as in the way. Rounding could make the
/// line slip through between two triangles otherwise.
const CLOSE: f64 = 1e-6;

/// Faces at one height that touch each other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overhang {
    pub triangles: Vec<u32>,
    /// Above the bed.
    pub height: f64,
    /// In square millimetres.
    pub area: f64,
}

/// Looks at the parts of a plate, each with its mesh and place. `floor` is as high as the first
/// layer goes: what's lower than that rests on the bed. Only parts for which `solid` is true have
/// an outside to look at.
pub fn overhangs<E>(
    parts: &[(&Mesh, &Transform, &Placed, bool)],
    floor: f64,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Vec<Vec<Overhang>>, E> {
    let mut found = Vec::new();
    for (own, (mesh, place, placed, solid)) in parts.iter().enumerate() {
        let mut open = Vec::new();
        if *solid {
            for (number, corners) in (0u32..).zip(&placed.triangles) {
                if number.is_multiple_of(256) {
                    check()?;
                }
                let Some((height, area)) = facing_down(corners, place.mirrors()) else {
                    continue;
                };
                let middle = [0, 1].map(|axis| corners.iter().map(|c| c[axis]).sum::<f64>() / 3.0);
                let clear = height > floor
                    && parts.iter().enumerate().all(|(other, (_, _, below, _))| {
                        let but = (other == own).then_some(number);
                        is_clear(&below.triangles, &below.boxes, middle, height, but)
                    });
                if clear {
                    open.push((number, height, area));
                }
            }
        }
        found.push(together(mesh, &open));
    }
    Ok(found)
}

/// How high a level face is and how large, if it looks down.
fn facing_down([a, b, c]: &[[f64; 3]; 3], mirrored: bool) -> Option<(f64, f64)> {
    if a[2] != b[2] || b[2] != c[2] {
        return None;
    }
    let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let twice = if mirrored { -twice } else { twice };
    (twice < 0.0).then_some((a[2], -twice / 2.0))
}

/// Whether nothing is between a place and the bed, apart from the face it's on.
fn is_clear(
    triangles: &[[[f64; 3]; 3]],
    boxes: &Boxes,
    middle: [f64; 2],
    height: f64,
    but: Option<u32>,
) -> bool {
    let [x, y] = middle;
    let low = [x - CLOSE, y - CLOSE, 0.0];
    let high = [x + CLOSE, y + CLOSE, height + CLOSE];
    let blocked = boxes.meeting(low, high, &mut |number| {
        let there = Some(number) != but && blocks(&triangles[number as usize], middle, height);
        if there {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    blocked.is_continue()
}

/// Whether a triangle is on the way straight down from here.
fn blocks(triangle: &[[f64; 3]; 3], [x, y]: [f64; 2], height: f64) -> bool {
    let flat = triangle.map(|corner| [corner[0] - x, corner[1] - y]);
    let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    let shares = [(1, 2), (2, 0), (0, 1)].map(|(i, j)| cross(flat[i], flat[j]));
    let whole: f64 = shares.iter().sum();
    let inside = shares.iter().all(|share| share * whole.signum() >= 0.0);
    if inside && whole.abs() > CLOSE * CLOSE {
        let there = (0..3)
            .map(|i| shares[i] / whole * triangle[i][2])
            .sum::<f64>();
        return there <= height + CLOSE;
    }
    // It may still pass a side closely, or the triangle stands upright.
    [(0, 1), (1, 2), (2, 0)].into_iter().any(|(i, j)| {
        let (from, to) = (flat[i], flat[j]);
        let way = [to[0] - from[0], to[1] - from[1]];
        let long = way[0] * way[0] + way[1] * way[1];
        let share = if long > 0.0 {
            (-(from[0] * way[0] + from[1] * way[1]) / long).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let near = [from[0] + share * way[0], from[1] + share * way[1]];
        let (one, other) = (triangle[i][2], triangle[j][2]);
        let there = if long > 0.0 {
            one + (other - one) * share
        } else {
            one.min(other)
        };
        near[0].hypot(near[1]) <= CLOSE && there <= height + CLOSE
    })
}

/// Joins faces that share corners and are at the same height.
fn together(mesh: &Mesh, open: &[(u32, f64, f64)]) -> Vec<Overhang> {
    let mut group: Vec<usize> = (0..open.len()).collect();
    fn root(group: &mut [usize], mut item: usize) -> usize {
        while group[item] != item {
            group[item] = group[group[item]];
            item = group[item];
        }
        item
    }
    let mut corners: BTreeMap<u32, usize> = BTreeMap::new();
    for (position, (number, ..)) in open.iter().enumerate() {
        for corner in mesh.triangles()[*number as usize] {
            if let Some(other) = corners.insert(corner, position) {
                let (a, b) = (root(&mut group, position), root(&mut group, other));
                group[a.max(b)] = a.min(b);
            }
        }
    }
    let mut found: BTreeMap<usize, Overhang> = BTreeMap::new();
    for (position, (number, height, area)) in open.iter().enumerate() {
        let face = found
            .entry(root(&mut group, position))
            .or_insert_with(|| Overhang {
                triangles: Vec::new(),
                height: *height,
                area: 0.0,
            });
        face.triangles.push(*number);
        face.area += area;
    }
    found.into_values().collect()
}
