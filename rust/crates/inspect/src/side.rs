//! What's at a place on a surface: a flat side or a round one, and the nearest corner or edge.

use crate::round::Round;
use glam::DVec3;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use studio_mesh::{Surface, Transform};

type Point = [f64; 3];

/// Files store rounded numbers, so corners can be this far out of line, in millimetres.
pub const ROUNDING: f64 = 1e-4;
/// How much a triangle may slope away from a flat side: half a degree.
pub const SLOPE: f64 = 0.0087;
/// How far any corner may be from the plane of a flat side, in millimetres.
const UNEVEN: f64 = 0.01;
/// Any surface looks flat in a place this small, in square millimetres.
const SPECK: f64 = 0.1;
/// Neighbouring strips of a round side turn by less than this many degrees. Eight sides or fewer
/// aren't round.
pub const STRIP: f64 = 40.0;
/// From this many degrees on, it's an edge.
const SHARP: f64 = 20.0;
/// Two triangles that face the same way, up to a tenth of a degree. This is the cosine.
pub const STRAIGHT: f64 = 0.999_998_5;
/// A flat side is this many times wider than the strips of a round side next to it. All its corners
/// can be on the same circle, as on a shaft with a flat place.
pub const WIDE: f64 = 2.5;

/// One side of a part, measured where the part is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Side {
    /// In square millimetres.
    pub area: f64,
    pub form: Form,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Form {
    Flat {
        /// Straight out from it. Its length is 1.
        facing: Point,
        middle: Point,
        /// How many holes are in it, if that was counted.
        openings: Option<usize>,
    },
    /// Part of a cylinder, or all of it.
    Round {
        /// Along the middle. Its length is 1.
        axis: Point,
        /// Halfway along the axis.
        middle: Point,
        radius: f64,
        /// How long or deep it is.
        length: f64,
        /// All the way around. A rounded edge isn't.
        whole: bool,
        /// A hole, and not a rod.
        hollow: bool,
    },
    /// Bent in some other way.
    Other,
}

impl Form {
    /// The same side, looked at from behind.
    pub fn turned_over(mut self) -> Self {
        match &mut self {
            Self::Flat { facing, .. } => *facing = facing.map(|part| -part),
            Self::Round { hollow, .. } => *hollow = !*hollow,
            Self::Other => {}
        }
        self
    }
}

/// A side of a mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshSide {
    pub side: Side,
    /// The lines around it.
    pub outline: Vec<[Point; 2]>,
}

/// What a click was meant for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Near {
    Corner,
    Edge,
    Nothing,
}

/// How two sides lie.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Between {
    /// Two flat ones that are level with each other, this far apart.
    Sides(f64),
    /// Two flat ones that aren't, in degrees.
    Angle(f64),
    /// The middles of two round ones that run the same way.
    Middles(f64),
    /// The middle of a round one that runs along a flat one.
    MiddleAndSide(f64),
}

/// The triangles of a mesh, where they are.
pub struct Placed<'a> {
    pub surface: &'a Surface,
    pub place: &'a Transform,
}

/// Looks at the side that a triangle is part of. `None` if that's neither flat nor round, such as
/// on a figure.
pub fn side(surface: &Surface, triangle: u32, place: &Transform) -> Option<MeshSide> {
    let placed = Placed { surface, place };
    let (triangles, form) = if let Some(round) = placed.round(triangle) {
        let form = placed.describe(&round, triangle);
        (round.triangles, form)
    } else {
        let (triangles, facing) = placed.flat(triangle)?;
        let out = if place.mirrors() { -facing } else { facing };
        let form = Form::Flat {
            facing: out.to_array(),
            middle: placed.middle(&triangles).to_array(),
            openings: None,
        };
        (triangles, form)
    };
    let area = placed.area(&triangles);
    (area.is_finite() && area > 0.0).then(|| MeshSide {
        side: Side { area, form },
        outline: placed.outline(&triangles),
    })
}

impl Placed<'_> {
    pub fn corners(&self, triangle: u32) -> [DVec3; 3] {
        let corners = self.surface.corners(triangle, self.place);
        corners.map(DVec3::from)
    }

    /// Straight out from a triangle, as long as twice its area.
    pub fn out(&self, triangle: u32) -> DVec3 {
        let [a, b, c] = self.corners(triangle);
        (b - a).cross(c - a)
    }

    pub fn area(&self, triangles: &[u32]) -> f64 {
        let areas = triangles
            .iter()
            .map(|triangle| self.out(*triangle).length());
        areas.sum::<f64>() / 2.0
    }

    /// Where it would balance.
    pub fn middle(&self, triangles: &[u32]) -> DVec3 {
        let (mut sum, mut all) = (DVec3::ZERO, 0.0);
        for triangle in triangles {
            let [a, b, c] = self.corners(*triangle);
            let area = self.out(*triangle).length();
            sum += (a + b + c) / 3.0 * area;
            all += area;
        }
        sum / all
    }

    /// The triangles around `start` that lie in one plane with it, and which way that faces.
    /// `loose` allows them to be that many times further out of line.
    pub fn level(&self, start: u32, loose: f64) -> Option<(Vec<u32>, DVec3)> {
        // A large triangle says best where the plane is.
        let mut guide = start;
        let mut result = None;
        for _ in 0..4 {
            let facing = self.out(guide).try_normalize()?;
            let on = self.corners(guide)[0];
            let found = self.surface.spread(start, |_, next| {
                let [a, b, c] = self.corners(next);
                let heights = [a, b, c].map(|corner| (corner - on).dot(facing));
                let low = heights.into_iter().fold(f64::INFINITY, f64::min);
                let high = heights.into_iter().fold(f64::NEG_INFINITY, f64::max);
                let out = (b - a).cross(c - a);
                let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
                let wide = if longest > 0.0 {
                    out.length() / longest
                } else {
                    0.0
                };
                out.dot(facing) >= 0.0
                    && low.abs().max(high.abs()) <= UNEVEN * loose
                    && high - low <= ROUNDING + wide * SLOPE * loose
            });
            let size = |triangle: &u32| self.out(*triangle).length();
            let largest = found.iter().copied();
            let largest = largest.max_by(|a, b| size(a).total_cmp(&size(b)))?;
            result = Some((found, facing));
            // Among equals it would only wander off.
            if size(&largest) <= size(&guide) * 4.0 {
                break;
            }
            guide = largest;
        }
        result
    }

    fn flat(&self, start: u32) -> Option<(Vec<u32>, DVec3)> {
        let (found, facing) = self.level(start, 1.0)?;
        // A piece of something that bends gets larger if it's allowed to be less flat.
        let (more, _) = self.level(start, 2.0)?;
        let own = self.area(&found);
        let bends = own < SPECK || self.area(&more) >= own * 1.3 || self.is_facet(&found, facing);
        (!bends).then_some((found, facing))
    }

    /// Whether this is only one of the flat pieces that something bent is made of. Those are about
    /// as large or as wide as what's around them, and mostly there's no sharp edge in between.
    fn is_facet(&self, triangles: &[u32], facing: DVec3) -> bool {
        /// How many of the pieces around it are measured.
        const LOOKS: usize = 8;
        let (least, less) = (SHARP.to_radians().cos(), STRIP.to_radians().cos());
        let own = self.area(triangles);
        let piece = |triangle: u32| self.level(triangle, 1.0).map(|(piece, _)| piece);
        // With few pieces the edges in between are sharper. Then all of them are about as large.
        let wide = self.width(triangles);
        let mut row: HashSet<u32> = HashSet::new();
        let mut alike = |next: u32| {
            let same = |own: f64, other: f64| (own / WIDE..own * WIDE).contains(&other);
            let Some(piece) = piece(next) else {
                return false;
            };
            let alike = same(own, self.area(&piece)) || same(wide, self.width(&piece));
            if alike {
                row.extend(piece.iter().min());
            }
            alike
        };
        let (mut gentle, mut all, mut same_kind) = (0.0, 0.0, 0.0);
        let mut beside = Vec::new();
        for (triangle, side) in self.border(triangles) {
            let corners = self.corners(triangle);
            let long = corners[side].distance(corners[(side + 1) % 3]);
            all += long;
            let next: Vec<_> = self.surface.across(triangle, side).collect();
            if let [next] = next[..] {
                let same = facing.dot(self.out(next).normalize_or_zero());
                let like = same > less && alike(next);
                if like && same > least {
                    same_kind += long;
                }
                if like || same > least {
                    gentle += long;
                    beside.push(next);
                }
            }
        }
        // One in a row of them, such as around a cone, or the first of a row that ends here.
        if row.len() > 1 || same_kind > all / 4.0 {
            return true;
        }
        if gentle <= all / 2.0 {
            return false;
        }
        let usual = self.area(&beside) / beside.len() as f64;
        // The top of a ring is a long narrow strip, just like those next to it.
        let some = beside.iter().step_by(beside.len().div_ceil(LOOKS));
        let mut widths: Vec<f64> = some
            .filter_map(|next| Some(self.width(&piece(*next)?)))
            .collect();
        widths.sort_by(f64::total_cmp);
        let usual_width = widths.get(widths.len() / 2).copied().unwrap_or(0.0);
        own < usual * 6.0 || wide < usual_width * 1.5
    }

    /// The sides of these triangles that aren't shared by two of them.
    pub fn border(&self, triangles: &[u32]) -> Vec<(u32, usize)> {
        let inside: HashSet<u32> = triangles.iter().copied().collect();
        let sides = triangles
            .iter()
            .flat_map(|triangle| [0, 1, 2].map(|side| (*triangle, side)));
        sides
            .filter(|(triangle, side)| {
                let mut across = self.surface.across(*triangle, *side);
                !across.any(|next| inside.contains(&next))
            })
            .collect()
    }

    /// How wide a piece is, on average.
    fn width(&self, triangles: &[u32]) -> f64 {
        let sides = self.border(triangles).into_iter().map(|(triangle, side)| {
            let corners = self.corners(triangle);
            corners[side].distance(corners[(side + 1) % 3])
        });
        let around: f64 = sides.sum();
        if around > 0.0 {
            2.0 * self.area(triangles) / around
        } else {
            0.0
        }
    }

    pub fn ends(&self, triangle: u32, side: usize) -> [DVec3; 2] {
        let corners = self.corners(triangle);
        [corners[side], corners[(side + 1) % 3]]
    }

    fn describe(&self, round: &Round, start: u32) -> Form {
        let Round { axis, on, .. } = *round;
        let corners = round.triangles.iter().flat_map(|t| self.corners(*t));
        let along = corners.map(|corner| (corner - on).dot(axis));
        let (low, high) = along.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), at| {
            (low.min(at), high.max(at))
        });
        let inward = (on - self.corners(start)[0]).reject_from_normalized(axis);
        let hollow = self.out(start).dot(inward) > 0.0;
        Form::Round {
            axis: axis.to_array(),
            middle: (on + axis * f64::midpoint(low, high)).to_array(),
            radius: round.radius,
            length: high - low,
            whole: round.whole,
            hollow: hollow != self.place.mirrors(),
        }
    }

    /// The lines around these triangles.
    fn outline(&self, triangles: &[u32]) -> Vec<[Point; 2]> {
        let border = self.border(triangles).into_iter();
        let line = |(triangle, side): (u32, usize)| {
            let corners = self.surface.corners(triangle, self.place);
            [corners[side], corners[(side + 1) % 3]]
        };
        border.map(line).collect()
    }
}

/// Moves a place on `triangle` to a corner or an edge if there's one within `reach`, in
/// millimetres. Corners win.
pub fn snap(
    surface: &Surface,
    triangle: u32,
    at: Point,
    reach: f64,
    place: &Transform,
) -> (Point, Near) {
    let placed = Placed { surface, place };
    let least = SHARP.to_radians().cos();
    // Every edge that could be meant, by the numbers of its ends.
    let mut edges: BTreeMap<(u32, u32), [DVec3; 2]> = BTreeMap::new();
    for triangle in surface.swept(triangle, [at, at], reach, place) {
        let (numbers, corners) = (
            surface.mesh().triangles()[triangle as usize],
            placed.corners(triangle),
        );
        let out = placed.out(triangle).normalize_or_zero();
        for side in 0..3 {
            let mut across = surface.across(triangle, side);
            // Where something open ends, or where more than two sides meet, is always an edge.
            let sharp = match (across.next(), across.next()) {
                (Some(next), None) => {
                    let next = placed.out(next).normalize_or_zero();
                    out != DVec3::ZERO && next != DVec3::ZERO && out.dot(next) < least
                }
                _ => true,
            };
            let other = (side + 1) % 3;
            if sharp {
                let (a, b) = (numbers[side], numbers[other]);
                let ends = [corners[side], corners[other]];
                let (key, ends) = if a < b {
                    ((a, b), ends)
                } else {
                    ((b, a), [ends[1], ends[0]])
                };
                edges.insert(key, ends);
            }
        }
    }
    let at = DVec3::from(at);
    let mut ends: BTreeMap<u32, (DVec3, Vec<DVec3>)> = BTreeMap::new();
    for ((a, b), [from, to]) in &edges {
        let way = (*to - *from).normalize_or_zero();
        ends.entry(*a).or_insert((*from, Vec::new())).1.push(way);
        ends.entry(*b).or_insert((*to, Vec::new())).1.push(-way);
    }
    // Halfway along an edge there can be corners of triangles too, and a rim is made of short
    // straight pieces. Those aren't real corners.
    let bend = STRIP.to_radians().cos();
    let goes_on = |ways: &[DVec3]| matches!(ways, [a, b] if -a.dot(*b) > bend);
    let nearest = |places: &mut dyn Iterator<Item = DVec3>| {
        let near = places.filter(|place| place.distance(at) <= reach);
        near.min_by(|a, b| a.distance_squared(at).total_cmp(&b.distance_squared(at)))
    };
    let corners = ends.values().filter(|(_, ways)| !goes_on(ways));
    if let Some(corner) = nearest(&mut corners.map(|(corner, _)| *corner)) {
        return (corner.to_array(), Near::Corner);
    }
    let on_edge = |[from, to]: &[DVec3; 2]| {
        let way = *to - *from;
        let share = (at - *from).dot(way) / way.length_squared();
        *from + way * share.clamp(0.0, 1.0)
    };
    match nearest(&mut edges.values().map(on_edge)) {
        Some(edge) => (edge.to_array(), Near::Edge),
        None => (at.to_array(), Near::Nothing),
    }
}

/// How two sides lie, if there's something to say about that.
pub fn compare(one: &Side, other: &Side) -> Option<Between> {
    /// Less than a tenth of a degree is level.
    const LEVEL: f64 = 0.0017;
    let vector = DVec3::from;
    match (one.form, other.form) {
        (
            Form::Flat { facing, middle, .. },
            Form::Flat {
                facing: other,
                middle: there,
                ..
            },
        ) => {
            let (facing, other) = (vector(facing), vector(other));
            let turned = facing.cross(other).length();
            if turned < LEVEL {
                // Halfway between the two, so it's the same whichever comes first.
                let away = (vector(there) - vector(middle)).dot(halfway(facing, other));
                return Some(Between::Sides(away.abs()));
            }
            let degrees = turned.atan2(facing.dot(other).abs()).to_degrees();
            Some(Between::Angle(degrees))
        }
        (
            Form::Round { axis, middle, .. },
            Form::Round {
                axis: other,
                middle: there,
                ..
            },
        ) => {
            let (axis, other) = (vector(axis), vector(other));
            let away = vector(there) - vector(middle);
            let same_way = axis.cross(other).length() < LEVEL;
            let axis = halfway(axis, other);
            same_way.then(|| Between::Middles(away.reject_from_normalized(axis).length()))
        }
        (
            Form::Round { axis, middle, .. },
            Form::Flat {
                facing,
                middle: there,
                ..
            },
        )
        | (
            Form::Flat {
                facing,
                middle: there,
                ..
            },
            Form::Round { axis, middle, .. },
        ) => {
            let facing = vector(facing);
            let along = vector(axis).dot(facing).abs() < LEVEL;
            let away = (vector(there) - vector(middle)).dot(facing).abs();
            along.then_some(Between::MiddleAndSide(away))
        }
        (Form::Other, _) | (_, Form::Other) => None,
    }
}

/// The direction between two that are nearly the same, or nearly opposite.
fn halfway(one: DVec3, other: DVec3) -> DVec3 {
    let other = if one.dot(other) < 0.0 { -other } else { other };
    (one + other).normalize()
}
