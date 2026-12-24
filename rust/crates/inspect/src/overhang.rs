//! Level faces that look down and have nothing between them and the bed. They'd be printed in the
//! air.

use crate::{
    distance::middle,
    groups::Groups,
    relation::{Point, Triangle},
    surface::Placed,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, ops::ControlFlow};
use studio_mesh::{Mesh, Transform};

/// A face still counts as level if its corners differ this much in height, or if it slopes less than
/// a tenth of a degree. Turning a part leaves tiny differences, and people and files round their
/// numbers.
const LEVEL: f64 = 0.001;
const SLOPE: f64 = 0.001_75;
/// Something this close to the line straight down counts as in the way. Rounding could make the
/// line slip through between two triangles otherwise.
const CLOSE: f64 = 1e-6;
/// How many places of one face are looked at, about, and how much each of them stands for at
/// least, in square millimetres.
const LOOKS: f64 = 600.0;
const LEAST: f64 = 0.2;

/// Faces at one height that touch each other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overhang {
    /// In order.
    pub triangles: Vec<u32>,
    /// The piece of the part that it belongs to.
    pub piece: usize,
    /// Above the bed.
    pub height: f64,
    /// How much of it has nothing below it, in square millimetres. That's an estimate unless it's
    /// all of it.
    pub area: f64,
    /// All of it has nothing below it.
    pub whole: bool,
}

/// A part to look at.
pub struct Part<'a> {
    pub mesh: &'a Mesh,
    pub place: &'a Transform,
    pub placed: &'a Placed,
    /// Which piece each triangle is in.
    pub pieces: &'a [u32],
    /// It has an outside. Without one, there's no telling which faces look down.
    pub solid: bool,
}

/// Looks at the parts of a plate. `floor` is as high as the first layer goes: what's lower than
/// that rests on the bed. Faces of which less than `least` square millimetres hang are left out.
pub fn overhangs<E>(
    parts: &[Part<'_>],
    floor: f64,
    least: f64,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Vec<Vec<Overhang>>, E> {
    let mut found = Vec::new();
    for (own, part) in parts.iter().enumerate() {
        check()?;
        let mut hanging = Vec::new();
        if part.solid {
            for mut face in faces(part, floor) {
                let (mut clear, mut whole) = (0.0, true);
                for (number, (place, area)) in face.looks(part).into_iter().enumerate() {
                    if number.is_multiple_of(64) {
                        check()?;
                    }
                    let free = parts.iter().enumerate().all(|(other, below)| {
                        let own = other == own;
                        let itself = |number| own && face.triangles.binary_search(&number).is_ok();
                        is_clear(below.placed, place, itself)
                    });
                    clear += if free { area } else { 0.0 };
                    whole &= free;
                }
                face.whole = whole;
                if !whole {
                    face.area = clear;
                }
                if face.area >= least {
                    hanging.push(face);
                }
            }
        }
        found.push(hanging);
    }
    Ok(found)
}

/// Whether a triangle is level, and how high it starts then.
pub fn level([a, b, c]: &Triangle) -> Option<f64> {
    let least = |axis: usize| a[axis].min(b[axis]).min(c[axis]);
    let most = |axis: usize| a[axis].max(b[axis]).max(c[axis]);
    let [wide, deep, high] = [0, 1, 2].map(|axis| most(axis) - least(axis));
    (high <= LEVEL + SLOPE * wide.hypot(deep)).then(|| least(2))
}

/// How high a level face is and how large, if it looks down.
fn facing_down(triangle: &Triangle, mirrored: bool) -> Option<(f64, f64)> {
    let low = level(triangle)?;
    let [a, b, c] = triangle;
    let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let twice = if mirrored { -twice } else { twice };
    (twice < 0.0).then_some((low, -twice / 2.0))
}

/// The level faces above the first layer that look down, whatever is below them. Triangles of one
/// piece that share corners are one face.
fn faces(part: &Part<'_>, floor: f64) -> Vec<Overhang> {
    let mut level = Vec::new();
    for (number, corners) in (0u32..).zip(&part.placed.triangles) {
        let down = facing_down(corners, part.place.mirrors());
        if let Some((height, area)) = down.filter(|(height, _)| *height > floor) {
            level.push((number, height, area));
        }
    }
    let mut groups = Groups::new(level.len());
    let mut corners: HashMap<(u32, u32), usize> = HashMap::new();
    for (position, (number, ..)) in level.iter().enumerate() {
        let piece = part.pieces[*number as usize];
        for corner in part.mesh.triangles()[*number as usize] {
            if let Some(other) = corners.insert((piece, corner), position) {
                groups.join(position, other);
            }
        }
    }
    let mut found: Vec<Overhang> = Vec::new();
    let mut numbers: HashMap<usize, usize> = HashMap::new();
    for (position, (number, height, area)) in level.iter().enumerate() {
        let face = *numbers.entry(groups.root(position)).or_insert_with(|| {
            found.push(Overhang {
                triangles: Vec::new(),
                piece: part.pieces[*number as usize] as usize,
                height: *height,
                area: 0.0,
                whole: true,
            });
            found.len() - 1
        });
        found[face].triangles.push(*number);
        found[face].height = found[face].height.min(*height);
        found[face].area += area;
    }
    found
}

impl Overhang {
    /// Places all over the face, each with the area it stands for. A small triangle is looked at
    /// in the middle, a large one in several places, and of very many only some are looked at.
    fn looks(&self, part: &Part<'_>) -> Vec<(Point, f64)> {
        let each = (self.area / LOOKS).max(LEAST);
        let many = self.triangles.len() as f64 > LOOKS;
        let (mut looks, mut waiting) = (Vec::new(), each / 2.0);
        for triangle in &self.triangles {
            let corners = &part.placed.triangles[*triangle as usize];
            let area = facing_down(corners, part.place.mirrors()).map_or(0.0, |(_, area)| area);
            let (count, share) = if many {
                waiting += area;
                let count = (waiting / each) as usize;
                waiting -= count as f64 * each;
                (count, each)
            } else {
                let count = (area / each).ceil().max(1.0);
                (count as usize, area / count)
            };
            looks.extend((0..count).map(|number| (spread(corners, number), share)));
        }
        looks
    }
}

/// Places in a triangle that are spread evenly, however many there are. The first is the middle.
fn spread(triangle: &Triangle, number: usize) -> Point {
    if number == 0 {
        return middle(triangle);
    }
    // Steps that never repeat and fill a square evenly. The far half of the square is folded back
    // onto the triangle.
    let step = |by: f64| (0.5 + number as f64 * by).fract();
    let (mut s, mut t) = (step(0.754_877_666_246_692_7), step(0.569_840_290_998_053_2));
    if s + t > 1.0 {
        (s, t) = (1.0 - s, 1.0 - t);
    }
    let [a, b, c] = triangle;
    [0, 1, 2].map(|axis| a[axis] + s * (b[axis] - a[axis]) + t * (c[axis] - a[axis]))
}

/// Whether nothing is between a place and the bed, apart from the face it's on.
fn is_clear(below: &Placed, [x, y, z]: Point, itself: impl Fn(u32) -> bool) -> bool {
    let (place, top) = ([x, y], z + LEVEL);
    let low = [x - CLOSE, y - CLOSE, 0.0];
    let high = [x + CLOSE, y + CLOSE, top];
    let blocked = below.boxes.meeting(low, high, &mut |number| {
        let triangle = &below.triangles[number as usize];
        if blocks(triangle, place, top) && !itself(number) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    blocked.is_continue()
}

/// Whether a triangle is on the way straight down from here.
fn blocks(triangle: &Triangle, [x, y]: [f64; 2], height: f64) -> bool {
    let flat = triangle.map(|corner: Point| [corner[0] - x, corner[1] - y]);
    let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    let shares = [(1, 2), (2, 0), (0, 1)].map(|(i, j)| cross(flat[i], flat[j]));
    let whole: f64 = shares.iter().sum();
    let inside = shares.iter().all(|share| share * whole.signum() >= 0.0);
    if inside && whole.abs() > CLOSE * CLOSE {
        let there = (0..3)
            .map(|i| shares[i] / whole * triangle[i][2])
            .sum::<f64>();
        return there <= height;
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
        near[0].hypot(near[1]) <= CLOSE && there <= height
    })
}
