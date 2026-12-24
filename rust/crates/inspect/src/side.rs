//! What's at a place on a surface: a flat side or a round one, and the nearest corner or edge.

use glam::{DVec2, DVec3};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    f64::consts::TAU,
};
use studio_cad::goes_around;
use studio_mesh::{Surface, Transform};

type Point = [f64; 3];

/// Files store rounded numbers, so corners can be this far out of line, in millimetres.
const ROUNDING: f64 = 1e-4;
/// How much a triangle may slope away from a flat side: half a degree.
const SLOPE: f64 = 0.0087;
/// How far any corner may be from the plane of a flat side, in millimetres.
const UNEVEN: f64 = 0.01;
/// Any surface looks flat in a place this small, in square millimetres.
const SPECK: f64 = 0.1;
/// How far the corners of a round side may be from its circle, in millimetres. Files that keep two
/// decimals need this much.
const UNROUND: f64 = 0.01;
/// Neighbouring strips of a round side turn by less than this many degrees. Eight sides or fewer
/// aren't round.
const STRIP: f64 = 40.0;
/// Two flat sides fit on many circles. Three strips do if they're placed evenly, as at the tip of
/// an oval. Four only fit on one if they're really round.
const LEAST_STRIPS: usize = 4;
/// And all of them together by more than this many. On any bent surface there are places where a few
/// triangles happen to lie on a circle.
const LEAST_TURN: f64 = 30.0;
/// From this many degrees on, it's an edge.
const SHARP: f64 = 20.0;
/// Two triangles that face the same way, up to a tenth of a degree. This is the cosine.
const STRAIGHT: f64 = 0.999_998_5;
/// A strip of a round side runs along the axis, give or take this much.
const UPRIGHT: f64 = 0.035;
/// A flat side is this many times wider than the strips of a round side next to it. All its corners
/// can be on the same circle, as on a shaft with a flat place.
const WIDE: f64 = 2.5;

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
struct Placed<'a> {
    surface: &'a Surface,
    place: &'a Transform,
}

/// The middle of a round side.
struct Axle {
    /// Any point on it.
    on: DVec3,
    axis: DVec3,
}

/// One of the flat strips that a round side is made of.
struct Strip {
    triangles: Vec<u32>,
    facing: DVec3,
    /// From the axis to its middle.
    from_axis: DVec3,
    /// From where to where it goes around the axis, in radians from there.
    span: [f64; 2],
    /// From where to where it goes along the axis.
    reach: [f64; 2],
}

/// A side of a triangle at the end of a strip, and which triangle is across, if there's one.
struct Rim<'a> {
    ends: [DVec3; 2],
    strip: &'a Strip,
    next: Option<u32>,
}

impl Strip {
    fn width(&self) -> f64 {
        self.span[1] - self.span[0]
    }

    fn length(&self) -> f64 {
        self.reach[1] - self.reach[0]
    }
}

/// Part of a cylinder.
struct Round {
    triangles: Vec<u32>,
    axis: DVec3,
    /// Any point on the axis.
    on: DVec3,
    radius: f64,
    /// How far around it goes, in radians.
    turn: f64,
    whole: bool,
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
    fn corners(&self, triangle: u32) -> [DVec3; 3] {
        let corners = self.surface.corners(triangle, self.place);
        corners.map(DVec3::from)
    }

    /// Straight out from a triangle, as long as twice its area.
    fn out(&self, triangle: u32) -> DVec3 {
        let [a, b, c] = self.corners(triangle);
        (b - a).cross(c - a)
    }

    fn area(&self, triangles: &[u32]) -> f64 {
        let areas = triangles
            .iter()
            .map(|triangle| self.out(*triangle).length());
        areas.sum::<f64>() / 2.0
    }

    /// Where it would balance.
    fn middle(&self, triangles: &[u32]) -> DVec3 {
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
    fn level(&self, start: u32, loose: f64) -> Option<(Vec<u32>, DVec3)> {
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
        let bends = self.area(&more) >= self.area(&found) * 1.3 || self.is_facet(&found, facing);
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
        let (mut gentle, mut all) = (0.0, 0.0);
        let mut beside = Vec::new();
        for (triangle, side) in self.border(triangles) {
            let corners = self.corners(triangle);
            let long = corners[side].distance(corners[(side + 1) % 3]);
            all += long;
            let next: Vec<_> = self.surface.across(triangle, side).collect();
            if let [next] = next[..] {
                let same = facing.dot(self.out(next).normalize_or_zero());
                if same > less && alike(next) || same > least {
                    gentle += long;
                    beside.push(next);
                }
            }
        }
        // One in a row of them, such as around a cone.
        if row.len() > 1 {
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
        own < SPECK || own < usual * 6.0 || wide < usual_width * 1.5
    }

    /// The sides of these triangles that aren't shared by two of them.
    fn border(&self, triangles: &[u32]) -> Vec<(u32, usize)> {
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

    /// Programs make a round side out of flat strips that run along it. So the folds between the
    /// strips say which way it goes, and all of them lie on one circle.
    fn round(&self, start: u32) -> Option<Round> {
        let strip = self.level(start, 1.0)?;
        let folds = self.folds(&strip);
        self.round_from(start, &strip.0, &folds).or_else(|| {
            // If a hole or a flat side cuts this strip off, it says little about the circle. The
            // strips next to it know better.
            const TRIES: usize = 3;
            let (mut tries, mut tried) = (0, HashSet::new());
            folds.iter().find_map(|(.., next)| {
                if tries == TRIES || tried.contains(next) {
                    return None;
                }
                let strip = self.level(*next, 1.0)?;
                tries += 1;
                tried.extend(strip.0.iter().copied());
                let round = self.round_from(*next, &strip.0, &self.folds(&strip))?;
                round.triangles.contains(&start).then_some(round)
            })
        })
    }

    /// Where a flat piece meets others that face nearly the same way, and which triangle is there.
    /// The longest come first.
    fn folds(&self, (strip, facing): &(Vec<u32>, DVec3)) -> Vec<(DVec3, DVec3, u32)> {
        let inside: HashSet<u32> = strip.iter().copied().collect();
        let least = STRIP.to_radians().cos();
        let mut folds = Vec::new();
        for triangle in strip {
            let corners = self.corners(*triangle);
            for side in 0..3 {
                for next in self.surface.across(*triangle, side) {
                    let turn = facing.dot(self.out(next).normalize_or_zero());
                    if !inside.contains(&next) && turn > least {
                        folds.push((corners[side], corners[(side + 1) % 3], next));
                    }
                }
            }
        }
        folds.sort_by(|a, b| b.0.distance(b.1).total_cmp(&a.0.distance(a.1)));
        folds
    }

    fn round_from(
        &self,
        start: u32,
        strip: &[u32],
        folds: &[(DVec3, DVec3, u32)],
    ) -> Option<Round> {
        let mut best: Option<Round> = None;
        let mut tried: Vec<(DVec3, DVec3)> = Vec::new();
        for &(from, to, next) in folds {
            let Some(axis) = (to - from).try_normalize() else {
                continue;
            };
            // Pieces of one long fold all say the same.
            let same = |(on, along): &(DVec3, DVec3)| {
                let away = |point: DVec3| (point - *on).reject_from_normalized(*along).length();
                away(from).max(away(to)) < UNEVEN
            };
            if tried.iter().any(same) {
                continue;
            }
            tried.push((from, axis));
            let round = self.around_fold(start, strip, next, from, axis);
            best = match (best, round) {
                (Some(old), Some(new)) if new.turn <= old.turn => Some(old),
                (old, new) => new.or(old),
            };
            if tried.len() == 6 {
                break;
            }
        }
        best
    }

    /// The round side that `strip` and what's across one of its folds are both part of, if they
    /// are.
    fn around_fold(
        &self,
        start: u32,
        strip: &[u32],
        next: u32,
        on: DVec3,
        axis: DVec3,
    ) -> Option<Round> {
        let (right, up) = axis.any_orthonormal_pair();
        let flat = |point: DVec3| DVec2::new((point - on).dot(right), (point - on).dot(up));
        let corners = |triangles: &[u32]| -> Vec<DVec2> {
            let corners = triangles
                .iter()
                .flat_map(|triangle| self.corners(*triangle));
            corners.map(flat).collect()
        };
        let far = |triangles: &[u32]| {
            let corners = corners(triangles).into_iter();
            corners.max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))
        };
        let (beside, _) = self.level(next, 1.0)?;
        let (middle, radius) = fit(&[far(strip)?, DVec2::ZERO, far(&beside)?])?;

        let [start_a, ..] = self.corners(start).map(flat);
        let start_out = self.out(start);
        let start_out = DVec2::new(start_out.dot(right), start_out.dot(up));
        let least = STRIP.to_radians().cos();
        let grow = |middle: DVec2, radius: f64, loose: f64, but: &HashSet<u32>| {
            let room = UNROUND * loose;
            // Whether the triangles face the middle or away from it.
            let way = start_out.dot(start_a - middle).signum();
            self.surface.spread(start, |_, next| {
                let corners = self.corners(next).map(flat);
                let on_it = |corner: &DVec2| (corner.distance(middle) - radius).abs() <= room;
                let out = self.out(next);
                let straight = DVec2::new(out.dot(right), out.dot(up)).dot(
                    ((corners[0] + corners[1] + corners[2]) / 3.0 - middle).normalize_or_zero(),
                );
                // One without area doesn't face anywhere.
                !but.contains(&next)
                    && corners.iter().all(on_it)
                    && straight * way >= out.length() * least
            })
        };
        // Where on the circle the corners are. Those above each other count once.
        let angles = |triangles: &[u32], middle: DVec2, radius: f64| {
            let corners = corners(triangles).into_iter();
            let mut angles: Vec<f64> = corners.map(|c| (c - middle).to_angle()).collect();
            angles.sort_by(f64::total_cmp);
            angles.dedup_by(|a, b| (*a - *b) * radius < ROUNDING * 10.0);
            angles
        };
        // The lines between strips run along the axis, so from here they're points: the ends of all
        // of them, and how many different ones there are, up to as many as matter. That also counts
        // the lines where the round side ends.
        let lines = |triangles: &[u32]| -> (Vec<DVec2>, usize) {
            let inside: HashSet<u32> = triangles.iter().copied().collect();
            let (mut between, mut different) = (Vec::new(), Vec::<DVec2>::new());
            for triangle in triangles {
                let (corners, out) = (self.corners(*triangle), self.out(*triangle));
                let out = out.normalize_or_zero();
                for side in 0..3 {
                    let ends = [corners[side], corners[(side + 1) % 3]];
                    let points = ends.map(flat);
                    if points[0].distance(points[1]) > UNROUND * 2.0
                        || ends[0].distance(ends[1]) < UNROUND * 4.0
                    {
                        continue;
                    }
                    let mut next = self.surface.across(*triangle, side);
                    if let Some(next) = next.find(|next| inside.contains(next)) {
                        if out.dot(self.out(next).normalize_or_zero()) > STRAIGHT {
                            // It's in the middle of a strip.
                            continue;
                        }
                        between.extend(points);
                    }
                    let known = |line: &DVec2| line.distance(points[0]) < UNROUND * 2.0;
                    if different.len() < LEAST_STRIPS && !different.iter().any(known) {
                        different.push(points[0]);
                    }
                }
            }
            (between, different.len())
        };
        // Three points close together only say roughly where the circle is. More of it says more.
        let settle = |mut found: Vec<u32>, loose: f64, but: &HashSet<u32>| {
            let mut circle = None;
            for _ in 0..8 {
                let (middle, radius) = fit(&corners(&found))?;
                let again = grow(middle, radius, loose, but);
                let same = again.len() == found.len();
                (found, circle) = (again, Some((middle, radius)));
                if same {
                    break;
                }
            }
            circle.map(|(middle, radius)| (found, middle, radius))
        };
        // If the numbers in the file were rounded, the first guess can be so rough that it needs
        // more room.
        let first = [1.0, 3.0, 9.0]
            .into_iter()
            .map(|loose| grow(middle, radius, loose, &HashSet::new()))
            .find(|first| angles(first, middle, radius).len() > LEAST_STRIPS)?;
        let (found, middle, radius) = settle(first, 1.0, &HashSet::new())?;
        let axle = Axle {
            on: on + right * middle.x + up * middle.y,
            axis,
        };
        let flats = self.flats(&self.strips(&found, &axle));
        if flats.contains(&start) {
            return None;
        }
        let (known, middle, radius) = if flats.is_empty() {
            (found, middle, radius)
        } else {
            settle(grow(middle, radius, 1.0, &flats), 1.0, &flats)?
        };
        // What's between two strips is sure to be on the circle. Where a round side ends, it may have
        // been cut off anywhere.
        let (between, different) = lines(&known);
        if different < LEAST_STRIPS {
            return None;
        }
        let better = fit(&between).filter(|(middle, radius)| {
            let off = |line: &DVec2| (line.distance(*middle) - radius).abs();
            between.len() >= LEAST_STRIPS * 2 && between.iter().all(|line| off(line) <= UNROUND)
        });
        let (middle, radius) = better.unwrap_or((middle, radius));
        let found = {
            let axle = Axle {
                on: on + right * middle.x + up * middle.y,
                axis,
            };
            let strips = self.strips(&known, &axle);
            let widest = strips.iter().map(Strip::width).fold(0.0, f64::max);
            // Where a hole or a flat side cuts a strip off, its new corners are on the strip. So
            // they're as far inside the circle as the middle of a strip at most.
            let inner = radius * (widest.min(STRIP.to_radians()) / 2.0).cos() - UNROUND;
            let sure: HashSet<u32> = known.iter().copied().collect();
            let way = start_out.dot(start_a - middle).signum();
            self.surface.spread(start, |_, next| {
                if sure.contains(&next) || flats.contains(&next) {
                    return sure.contains(&next);
                }
                let corners = self.corners(next).map(flat);
                let out = self.out(next);
                let level = DVec2::new(out.dot(right), out.dot(up)).normalize_or_zero();
                let near =
                    |corner: &DVec2| (inner..=radius + UNROUND).contains(&corner.distance(middle));
                corners.iter().all(near)
                    && out.dot(axis).abs() <= out.length() * UPRIGHT
                    && (out == DVec3::ZERO || level.dot(corners[0] - middle) * way >= inner)
            })
        };
        let angles = angles(&found, middle, radius);
        let first = angles.first()? + TAU;
        let next = angles.iter().skip(1).copied().chain([first]);
        let mut gaps: Vec<_> = angles
            .iter()
            .zip(next)
            .map(|(from, to)| to - from)
            .collect();
        gaps.sort_by(|a, b| b.total_cmp(a));
        // The widest gap is where it ends, unless it goes all the way around.
        let (turn, strip) = (TAU - gaps[0], gaps.get(1).copied().unwrap_or(TAU));
        // A wide flat side between two roundings fits on a circle too.
        let even =
            angles.len() > LEAST_STRIPS && turn > LEAST_TURN.to_radians() && strip < turn * 0.45;
        if !even {
            return None;
        }
        // An oval is nearly round in some places. But it gets larger if it's allowed to be less
        // round, or it goes on bending the same way where the circle ends. A flat side can go on
        // from there too, but that's wider than the strips.
        let usual = turn / (angles.len() - 1) as f64;
        let inside: HashSet<u32> = found.iter().copied().collect();
        let out = |triangle: u32| {
            let out = self.out(triangle);
            DVec2::new(out.dot(right), out.dot(up))
        };
        let goes_on = |triangle: u32| {
            let corners = self.corners(triangle).map(flat);
            let own = (corners[0] + corners[1] + corners[2]) / 3.0 - middle;
            (0..3).any(|side| {
                let [from, to] = [corners[side], corners[(side + 1) % 3]];
                // Only the sides that run along the axis, so they're a point from here.
                if from.distance(to) > UNROUND * 2.0 {
                    return false;
                }
                let around = own.perp_dot(from - middle).signum();
                let mut next = self.surface.across(triangle, side);
                next.any(|next| {
                    let turned = out(triangle).angle_to(out(next)) * around;
                    let far = self.corners(next).map(|corner| flat(corner).distance(from));
                    let wide = far.into_iter().fold(0.0, f64::max);
                    !inside.contains(&next)
                        && (usual * 0.3..usual * 1.5).contains(&turned)
                        && wide < usual * radius * 3.0
                })
            })
        };
        let axle = Axle {
            on: on + right * middle.x + up * middle.y,
            axis,
        };
        let strips = self.strips(&found, &axle);
        let (mut more, ..) = settle(known, 3.0, &flats)?;
        let flats = self.flats(&self.strips(&more, &axle));
        more.retain(|triangle| !flats.contains(triangle));
        let real = strips.len() >= LEAST_STRIPS
            && self.area(&more) < self.area(&found) * 1.05
            && !found.iter().any(|triangle| goes_on(*triangle))
            && !self.bends_on(&strips, &axle, radius);
        // Strips next to each other end where the other one starts.
        let arcs = strips.iter().map(|strip| {
            let [low, high] = strip.span;
            let middle = strip.from_axis;
            let middle = DVec2::new(middle.dot(right), middle.dot(up)).to_angle();
            let start = (middle + low).rem_euclid(TAU);
            (start, start + high - low)
        });
        real.then(|| Round {
            whole: goes_around(arcs.collect(), ROUNDING * 10.0 / radius),
            triangles: found,
            axis,
            on: axle.on,
            radius,
            turn,
        })
    }

    /// Divides a round side into the flat strips that it's made of.
    fn strips(&self, triangles: &[u32], axle: &Axle) -> Vec<Strip> {
        let inside: HashSet<u32> = triangles.iter().copied().collect();
        let mut done: HashSet<u32> = HashSet::new();
        let mut strips = Vec::new();
        for triangle in triangles {
            if done.contains(triangle) {
                continue;
            }
            let facing = self.out(*triangle).normalize_or_zero();
            let own = self.surface.spread(*triangle, |_, next| {
                let same = self.out(next).normalize_or_zero().dot(facing);
                inside.contains(&next) && !done.contains(&next) && same > 1.0 - SLOPE * SLOPE
            });
            done.extend(&own);
            let level = facing.reject_from_normalized(axle.axis).normalize_or_zero();
            let inwards = level.dot(self.corners(*triangle)[0] - axle.on) < 0.0;
            let from_axis = if inwards { -level } else { level };
            let around = axle.axis.cross(from_axis);
            let corners = own.iter().flat_map(|triangle| self.corners(*triangle));
            let corners: Vec<_> = corners.map(|corner| corner - axle.on).collect();
            let mut strip = Strip {
                triangles: own,
                facing,
                from_axis,
                span: [f64::INFINITY, f64::NEG_INFINITY],
                reach: [f64::INFINITY, f64::NEG_INFINITY],
            };
            for away in corners {
                let angle = away.dot(around).atan2(away.dot(from_axis));
                let along = away.dot(axle.axis);
                strip.span = [strip.span[0].min(angle), strip.span[1].max(angle)];
                strip.reach = [strip.reach[0].min(along), strip.reach[1].max(along)];
            }
            strips.push(strip);
        }
        strips
    }

    /// The triangles of strips that are much wider than those next to them. Those are flat sides
    /// that just happen to fit on the circle.
    fn flats(&self, strips: &[Strip]) -> HashSet<u32> {
        let mut home: BTreeMap<u32, usize> = BTreeMap::new();
        for (number, strip) in strips.iter().enumerate() {
            home.extend(strip.triangles.iter().map(|triangle| (*triangle, number)));
        }
        /// A flat side that takes up less than this many degrees makes no difference.
        const SLIGHT: f64 = 5.0;
        let mut widths: Vec<f64> = strips.iter().map(Strip::width).collect();
        widths.sort_by(f64::total_cmp);
        let usual = widths.get(widths.len() / 2).copied().unwrap_or(0.0);
        let mut flats = HashSet::new();
        for (number, strip) in strips.iter().enumerate() {
            let width = strip.width();
            if width < SLIGHT.to_radians() || width < usual * 2.0 {
                continue;
            }
            let beside = strip.triangles.iter().flat_map(|triangle| {
                let next = (0..3).flat_map(|side| self.surface.across(*triangle, side));
                next.filter_map(|next| home.get(&next).copied())
            });
            let beside = beside.filter(|other| *other != number);
            let widest = beside.map(|other| strips[other].width());
            let widest = widest.fold(0.0, f64::max);
            if widest > 0.0 && width > widest * WIDE {
                flats.extend(&strip.triangles);
            }
        }
        flats
    }

    /// Whether the surface goes on bending past an end of a round side. Then it's only a band of a
    /// ball or a piece of a ring.
    fn bends_on(&self, strips: &[Strip], axle: &Axle, radius: f64) -> bool {
        const LOOKS: usize = 24;
        let inside = strips.iter().flat_map(|strip| strip.triangles.iter());
        let inside: HashSet<u32> = inside.copied().collect();
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for strip in strips {
            (low, high) = (low.min(strip.reach[0]), high.max(strip.reach[1]));
        }
        let half = f64::midpoint(low, high);
        // Every side of a triangle at one of the two ends.
        let mut rims: [Vec<Rim<'_>>; 2] = [Vec::new(), Vec::new()];
        for strip in strips {
            for (triangle, side) in self.border(&strip.triangles) {
                let next: Vec<_> = self.surface.across(triangle, side).collect();
                let ends = self.ends(triangle, side);
                let way = (ends[1] - ends[0]).normalize_or_zero();
                if way.dot(axle.axis).abs() > 0.9 || next.iter().any(|n| inside.contains(n)) {
                    continue;
                }
                let next = if let [next] = next[..] {
                    Some(next)
                } else {
                    None
                };
                let along = (ends[0].midpoint(ends[1]) - axle.on).dot(axle.axis);
                rims[usize::from(along > half)].push(Rim { ends, strip, next });
            }
        }
        rims.iter().any(|rim| {
            let (mut on, mut all) = (0.0, 0.0);
            for side in rim.iter().step_by(rim.len().div_ceil(LOOKS).max(1)) {
                let long = side.ends[0].distance(side.ends[1]);
                all += long;
                if self.keeps_bending(side, radius) {
                    on += long;
                }
            }
            on > all / 3.0
        })
    }

    fn ends(&self, triangle: u32, side: usize) -> [DVec3; 2] {
        let corners = self.corners(triangle);
        [corners[side], corners[(side + 1) % 3]]
    }

    /// Follows the surface away from the end of a strip, for about as far as the strip is long.
    /// Whether it bends all the way, at least about as gently as the round side itself. A rounded
    /// edge bends more, and a cone doesn't go on bending.
    fn keeps_bending(&self, rim: &Rim<'_>, radius: f64) -> bool {
        const STEPS: usize = 40;
        const AS_FAR: f64 = 0.6;
        /// As far as two coarse steps can turn.
        const MOST: f64 = 2.0 * STRIP;
        let strip = rim.strip;
        let Some(mut next) = rim.next else {
            return false;
        };
        let (mut ends, mut before) = (rim.ends, strip.facing);
        let (mut gone, mut first) = (0.0, None);
        for step in 1..=STEPS {
            let Some((piece, facing)) = self.level(next, 1.0) else {
                return false;
            };
            let turned = strip.facing.angle_between(facing).to_degrees();
            if before.angle_between(facing).to_degrees() >= STRIP || turned > MOST {
                return false;
            }
            let first = *first.get_or_insert(turned);
            let way = (ends[1] - ends[0]).normalize_or_zero();
            let away = |point: DVec3| (point - ends[0]).reject_from_normalized(way).length();
            let corners = piece.iter().flat_map(|triangle| self.corners(*triangle));
            let far = corners.map(away).fold(0.0, f64::max);
            let middle = gone + far / 2.0;
            gone += far;
            if step > 1 && gone >= strip.length() * AS_FAR {
                return turned > first * 1.3
                    && turned > 0.5
                    && middle / turned.to_radians() >= radius * 0.4;
            }
            // On to what's across the far side.
            let mut best: Option<(f64, [DVec3; 2], u32)> = None;
            for (triangle, side) in self.border(&piece) {
                let across = self.ends(triangle, side);
                let near = away(across[0]).min(away(across[1]));
                if near > far * 0.3
                    && best.is_none_or(|(most, ..)| near > most)
                    && let Some(next) = self.surface.across(triangle, side).next()
                {
                    best = Some((near, across, next));
                }
            }
            let Some((_, across, beyond)) = best else {
                return false;
            };
            (ends, next, before) = (across, beyond, facing);
        }
        false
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

/// The circle that's closest to these points: its middle and radius. `None` if they're in a line.
fn fit(points: &[DVec2]) -> Option<(DVec2, f64)> {
    let number = points.len() as f64;
    let middle = points.iter().sum::<DVec2>() / number;
    // Least squares, for x² + y² = 2ax + 2by + c. Counting from their own middle makes the sums of
    // x and y zero, so c is on its own.
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    let (mut xz, mut yz, mut z) = (0.0, 0.0, 0.0);
    for point in points {
        let at = *point - middle;
        let square = at.length_squared();
        (xx, xy, yy) = (xx + at.x * at.x, xy + at.x * at.y, yy + at.y * at.y);
        (xz, yz, z) = (xz + at.x * square, yz + at.y * square, z + square);
    }
    let whole = xx * yy - xy * xy;
    if whole <= (xx + yy).powi(2) * 1e-14 {
        return None;
    }
    let from = DVec2::new(xz * yy - yz * xy, yz * xx - xz * xy) / (2.0 * whole);
    let radius = (from.length_squared() + z / number).sqrt();
    (from.is_finite() && radius.is_finite()).then_some((middle + from, radius))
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
