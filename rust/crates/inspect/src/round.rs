//! Finds out whether a triangle is part of a hole, a rod or a rounded edge, and how large that is.
//!
//! Programs make a round side out of flat strips that run along it. So the folds between the strips
//! say which way it goes, and all of them lie on one circle.

use crate::side::{Placed, ROUNDING, SLOPE, STRAIGHT, STRIP, WIDE};
use glam::{DVec2, DVec3};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    f64::consts::{PI, TAU},
};
use studio_cad::goes_around;

/// How far the corners of a round side may be from its circle, in millimetres. Files that keep two
/// decimals need this much.
const UNROUND: f64 = 0.01;
/// How far they may be if the numbers in the file are exact.
const EXACT: f64 = 5e-4;
/// Two flat sides fit on many circles. Three strips do if they're placed evenly, as at the tip of
/// an oval. Four only fit on one if they're really round.
const LEAST_STRIPS: usize = 4;
/// And all of them together by more than this many. On any bent surface there are places where a few
/// triangles happen to lie on a circle.
const LEAST_TURN: f64 = 30.0;
/// How far off a radius may be, in millimetres, and a fifth of a percent of itself on top. If it
/// could be more, nothing is said about it.
const UNSURE: f64 = 0.02;
/// A strip of a round side runs along the axis, give or take half a degree.
const UPRIGHT: f64 = SLOPE;

/// The middle of a round side.
#[derive(Clone, Copy)]
struct Axle {
    /// Any point on it.
    on: DVec3,
    axis: DVec3,
}

impl Axle {
    /// How far a point is from the surface of a rod around it. Negative inside.
    fn off(&self, point: DVec3, radius: f64) -> f64 {
        let away = (point - self.on).reject_from_normalized(self.axis);
        away.length() - radius
    }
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

/// Triangles that lie in one plane.
struct Piece {
    triangles: Vec<u32>,
    facing: DVec3,
    /// Where it meets others that face nearly the same way. The longest come first.
    folds: Vec<Fold>,
}

/// A side that two flat pieces share, from one of them.
struct Fold {
    ends: [DVec3; 2],
    /// The triangle on the other side.
    next: u32,
}

impl Fold {
    fn length(&self) -> f64 {
        self.ends[0].distance(self.ends[1])
    }

    fn way(&self) -> DVec3 {
        (self.ends[1] - self.ends[0]).normalize_or_zero()
    }

    fn runs_along(&self, axis: DVec3) -> bool {
        self.way().dot(axis).abs() > 0.99
    }
}

/// Part of a cylinder.
pub struct Round {
    pub triangles: Vec<u32>,
    pub axis: DVec3,
    /// Any point on the axis.
    pub on: DVec3,
    pub radius: f64,
    pub whole: bool,
}

#[derive(Clone, Copy)]
struct Circle {
    middle: DVec2,
    radius: f64,
}

impl Circle {
    /// How far outside a point is. Negative inside.
    fn off(&self, point: DVec2) -> f64 {
        point.distance(self.middle) - self.radius
    }
}

/// A mesh seen along an axis, so round sides are circles.
struct View<'a> {
    placed: &'a Placed<'a>,
    /// Where the round side is looked for.
    start: u32,
    /// How far corners may be from a circle.
    room: f64,
    on: DVec3,
    axis: DVec3,
    right: DVec3,
    up: DVec3,
}

impl<'a> View<'a> {
    fn new(placed: &'a Placed<'a>, start: u32, on: DVec3, axis: DVec3) -> Self {
        let (right, up) = axis.any_orthonormal_pair();
        Self {
            placed,
            start,
            room: UNROUND,
            on,
            axis,
            right,
            up,
        }
    }

    fn turned(&self, vector: DVec3) -> DVec2 {
        DVec2::new(vector.dot(self.right), vector.dot(self.up))
    }

    fn flat(&self, point: DVec3) -> DVec2 {
        self.turned(point - self.on)
    }

    fn axle(&self, circle: Circle) -> Axle {
        let Circle { middle, .. } = circle;
        Axle {
            on: self.on + self.right * middle.x + self.up * middle.y,
            axis: self.axis,
        }
    }

    fn corners(&self, triangle: u32) -> [DVec2; 3] {
        self.placed
            .corners(triangle)
            .map(|corner| self.flat(corner))
    }

    fn all_corners(&self, triangles: &[u32]) -> Vec<DVec2> {
        let corners = triangles
            .iter()
            .flat_map(|triangle| self.corners(*triangle));
        corners.collect()
    }

    /// The corner that's furthest from where the view is centred.
    fn far(&self, triangles: &[u32]) -> Option<DVec2> {
        let corners = self.all_corners(triangles).into_iter();
        corners.max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))
    }

    /// Whether the round side faces away from the middle of a circle or towards it: 1 or -1.
    fn way(&self, circle: Circle) -> f64 {
        let out = self.turned(self.placed.out(self.start));
        out.dot(self.corners(self.start)[0] - circle.middle)
            .signum()
    }

    /// Whether all corners of a triangle are on a circle, and it faces the same way as the rest.
    fn is_on(&self, triangle: u32, circle: Circle, loose: f64, way: f64) -> bool {
        let corners = self.corners(triangle);
        let out = self.placed.out(triangle);
        let middle = (corners[0] + corners[1] + corners[2]) / 3.0 - circle.middle;
        let straight = self.turned(out).dot(middle.normalize_or_zero());
        let near = |corner: &DVec2| circle.off(*corner).abs() <= self.room * loose;
        // One without area doesn't face anywhere.
        corners.iter().all(near) && straight * way >= out.length() * STRIP.to_radians().cos()
    }

    /// Everything around the start that's on a circle.
    fn grow(&self, circle: Circle, loose: f64, but: &HashSet<u32>) -> Vec<u32> {
        let way = self.way(circle);
        self.placed.surface.spread(self.start, |_, next| {
            !but.contains(&next) && self.is_on(next, circle, loose, way)
        })
    }

    /// Fits a circle to what's found, looks what's on that, and so on until nothing changes. Three
    /// points close together only say roughly where a circle is. More of it says more.
    fn settle(
        &self,
        mut found: Vec<u32>,
        loose: f64,
        but: &HashSet<u32>,
    ) -> Option<(Vec<u32>, Circle)> {
        let mut circle = None;
        for _ in 0..8 {
            let (now, _) = fit_most(self.all_corners(&found))?;
            let again = self.grow(now, loose, but);
            let same = again.len() == found.len();
            (found, circle) = (again, Some(now));
            if same {
                break;
            }
        }
        circle.map(|circle| (found, circle))
    }

    /// Triangles that belong to other sides, which just happen to have all their corners on the
    /// circle too. `None` if the start is one of them.
    fn others(&self, found: &[u32], circle: Circle) -> Option<HashSet<u32>> {
        let axle = self.axle(circle);
        let strips = self.placed.strips(found, &axle);
        let others = self.placed.others(&strips, &axle);
        (!others.contains(&self.start)).then_some(others)
    }

    /// Where on a circle the corners are. Those above each other count once.
    fn angles(&self, triangles: &[u32], circle: Circle) -> Vec<f64> {
        let corners = self.all_corners(triangles).into_iter();
        let angles = corners.map(|corner| (corner - circle.middle).to_angle());
        let mut angles: Vec<f64> = angles.collect();
        angles.sort_by(f64::total_cmp);
        angles.dedup_by(|a, b| (*a - *b) * circle.radius < ROUNDING * 10.0);
        angles
    }

    /// The lines that run along the axis, so from here they're points. The first ones are between
    /// two strips, the others are where the round side ends.
    fn lines(&self, triangles: &[u32]) -> [Vec<DVec2>; 2] {
        let inside: HashSet<u32> = triangles.iter().copied().collect();
        let mut found = [Vec::new(), Vec::new()];
        for triangle in triangles {
            let out = self.placed.out(*triangle).normalize_or_zero();
            for side in 0..3 {
                let ends = self.placed.ends(*triangle, side);
                let points = ends.map(|end| self.flat(end));
                if points[0].distance(points[1]) > UNROUND * 2.0
                    || ends[0].distance(ends[1]) < UNROUND * 4.0
                {
                    continue;
                }
                let mut next = self.placed.surface.across(*triangle, side);
                let next = next.find(|next| inside.contains(next));
                let same =
                    |next: u32| out.dot(self.placed.out(next).normalize_or_zero()) > STRAIGHT;
                // In the middle of a strip there's no line.
                if !next.is_some_and(same) {
                    found[usize::from(next.is_none())].push(points[0].midpoint(points[1]));
                }
            }
        }
        found
    }

    /// Whether a triangle is on a strip that a hole or a flat side cut off. Its new corners are on
    /// that strip, so they're as far inside the circle as the middle of a strip at most.
    fn is_cut(&self, triangle: u32, circle: Circle, widest: f64, way: f64) -> bool {
        let inner = circle.radius * (widest.min(STRIP.to_radians()) / 2.0).cos() - self.room;
        let outer = circle.radius + self.room;
        let corners = self.corners(triangle);
        let away = corners.map(|corner| corner.distance(circle.middle));
        let out = self.placed.out(triangle);
        let level = self.turned(out).normalize_or_zero();
        // A small one can seem to lean because its numbers are rounded.
        let [a, b, c] = self.placed.corners(triangle);
        let long = a.distance(b).max(a.distance(c)).max(ROUNDING);
        let leans = UPRIGHT + ROUNDING / long;
        away.iter().all(|away| (inner..=outer).contains(away))
            && out.dot(self.axis).abs() <= out.length() * leans
            && (out == DVec3::ZERO || level.dot(corners[0] - circle.middle) * way >= inner)
    }

    /// What `known` is a part of, with the strips that were cut off. `None` if the start isn't on
    /// it itself.
    fn with_cut_strips(
        &self,
        known: &[u32],
        circle: Circle,
        widest: f64,
        others: &HashSet<u32>,
    ) -> Option<Vec<u32>> {
        let way = self.way(circle);
        let known: HashSet<u32> = known.iter().copied().collect();
        let start = self.start;
        let there = self.is_on(start, circle, 1.0, way) || self.is_cut(start, circle, widest, way);
        there.then(|| {
            self.placed.surface.spread(start, |_, next| {
                next != start && known.contains(&next)
                    || !others.contains(&next) && self.is_cut(next, circle, widest, way)
            })
        })
    }

    /// Whether the round side goes on where it ends, with a strip about like its own. Then it isn't
    /// one circle, but something like an oval. A flat side can go on from there too, but that's
    /// wider than the strips.
    fn goes_on(&self, found: &[u32], circle: Circle, usual: f64) -> bool {
        let inside: HashSet<u32> = found.iter().copied().collect();
        let out = |triangle: u32| self.turned(self.placed.out(triangle));
        found.iter().any(|triangle| {
            let corners = self.corners(*triangle);
            let own = (corners[0] + corners[1] + corners[2]) / 3.0 - circle.middle;
            (0..3).any(|side| {
                let [from, to] = [corners[side], corners[(side + 1) % 3]];
                // Only the sides that run along the axis, so they're a point from here.
                if from.distance(to) > UNROUND * 2.0 {
                    return false;
                }
                let around = own.perp_dot(from - circle.middle).signum();
                let mut next = self.placed.surface.across(*triangle, side);
                next.any(|next| {
                    let turned = out(*triangle).angle_to(out(next)) * around;
                    let about =
                        !inside.contains(&next) && (usual * 0.3..usual * 1.5).contains(&turned);
                    let narrow = |(strip, _): (Vec<u32>, DVec3)| {
                        let corners = self.all_corners(&strip).into_iter();
                        let far = corners.map(|corner| corner.distance(from));
                        far.fold(0.0, f64::max) < usual * circle.radius * 3.0
                    };
                    about && self.placed.level(next, 1.0).is_some_and(narrow)
                })
            })
        })
    }

    /// The same view along a slightly different axis, so that what's found is as round as can be.
    /// `None` if that's something else.
    fn straightened(&self, found: &[u32], circle: Circle) -> Option<Self> {
        /// More corners than this don't say more.
        const ENOUGH: usize = 4000;
        let points = self.placed.points(found.iter().copied());
        let each = points.len().div_ceil(ENOUGH).max(1);
        let mut points: Vec<DVec3> = points.into_iter().step_by(each).collect();
        let mut axle = self.axle(circle);
        let mut radius = circle.radius;
        let least = points.len() / 2;
        for _ in 0..4 {
            (axle, radius) = straighten(&points, axle, radius)?;
            let (kept, _) = usual(&points, |point| axle.off(*point, radius));
            if kept.len() < least || kept.len() == points.len() {
                break;
            }
            points = kept;
        }
        let way = axle.axis * axle.axis.dot(self.axis).signum();
        // A large change means that it was no axis at all.
        (way.dot(self.axis) > 0.99).then(|| Self::new(self.placed, self.start, self.on, way))
    }
}

/// How many different points these are, up to as many as matter.
fn different<'a>(points: impl Iterator<Item = &'a DVec2>) -> usize {
    let mut different: Vec<DVec2> = Vec::new();
    for point in points {
        let known = |other: &DVec2| other.distance(*point) < UNROUND * 2.0;
        if different.len() < LEAST_STRIPS && !different.iter().any(known) {
            different.push(*point);
        }
    }
    different.len()
}

impl<'a> Placed<'a> {
    /// The round side that a triangle is part of, if there's one.
    pub fn round(&'a self, start: u32) -> Option<Round> {
        let near = self.nearby(start);
        let own = near.first()?;
        let mut elsewhere = HashSet::new();
        self.axes(&near)
            .into_iter()
            .find_map(|axis| self.along(start, own, axis, &mut elsewhere))
            .or_else(|| self.around_nearest(start, &near))
            .filter(|round| !round.triangles.iter().any(|t| elsewhere.contains(t)))
    }

    /// The flat piece around a triangle.
    fn piece(&self, triangle: u32) -> Option<Piece> {
        let (triangles, facing) = self.level(triangle, 1.0)?;
        let least = STRIP.to_radians().cos();
        let mut folds = Vec::new();
        for (triangle, side) in self.border(&triangles) {
            let ends = self.ends(triangle, side);
            let across = self.surface.across(triangle, side);
            let gentle = across.filter(|next| {
                let out = self.out(*next).normalize_or_zero();
                facing.dot(out) > least
            });
            folds.extend(gentle.map(|next| Fold { ends, next }));
        }
        folds.sort_by(|a, b| b.length().total_cmp(&a.length()));
        Some(Piece {
            triangles,
            facing,
            folds,
        })
    }

    /// The flat pieces around `start`, the nearest first. They're reached without crossing a sharp
    /// edge.
    fn nearby(&self, start: u32) -> Vec<Piece> {
        const MOST: usize = 48;
        let mut seen: HashSet<u32> = HashSet::new();
        let mut waiting = VecDeque::from([start]);
        let mut near: Vec<Piece> = Vec::new();
        while near.len() < MOST
            && let Some(triangle) = waiting.pop_front()
        {
            if seen.contains(&triangle) {
                continue;
            }
            let Some(piece) = self.piece(triangle) else {
                continue;
            };
            seen.extend(&piece.triangles);
            waiting.extend(piece.folds.iter().map(|fold| fold.next));
            near.push(piece);
        }
        near
    }

    /// Ways that a round side could run, the likeliest first. Its strips are folded along its axis.
    /// Near a hole some folds are a little off, but most of them agree.
    fn axes(&self, near: &[Piece]) -> Vec<DVec3> {
        const MOST: usize = 3;
        let folds = near.iter().flat_map(|piece| &piece.folds);
        let folds: Vec<_> = folds.filter(|f| f.length() > UNROUND * 4.0).collect();
        let mut axes: Vec<DVec3> = Vec::new();
        // First as exact as numbers in a file can be, and then with room for rounded ones.
        for off in [ROUNDING, UNROUND] {
            let mut ways: Vec<(f64, DVec3)> = Vec::new();
            for fold in &folds {
                let way = fold.way();
                if ways
                    .iter()
                    .any(|(_, known)| known.dot(way).abs() > 1.0 - 1e-9)
                {
                    continue;
                }
                let (mut support, mut sum) = (0.0, DVec3::ZERO);
                for other in &folds {
                    let along = other.way();
                    let short = fold.length().min(other.length());
                    if way.cross(along).length() * short <= off {
                        let weight = other.length();
                        support += weight;
                        sum += along * way.dot(along).signum() * weight * weight;
                    }
                }
                ways.push((support, sum.normalize_or(way)));
            }
            ways.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, way) in ways.into_iter().take(MOST) {
                if !axes.iter().any(|known| known.dot(way).abs() > 1.0 - 1e-9) {
                    axes.push(way);
                }
            }
        }
        axes
    }

    /// The round side around `start` that runs along `axis`, or nearly. `own` is the flat piece that
    /// it's on. Triangles of round sides that end before they get to `start` go to `elsewhere`, so
    /// nobody stretches those until they fit.
    fn along(
        &'a self,
        start: u32,
        own: &Piece,
        axis: DVec3,
        elsewhere: &mut HashSet<u32>,
    ) -> Option<Round> {
        const TRIES: usize = 3;
        let runs_along = |fold: &&Fold| fold.runs_along(axis);
        let fold = own.folds.iter().find(runs_along);
        if let Some(round) = fold.and_then(|fold| self.around_fold(start, own, fold, axis)) {
            return Some(round);
        }
        // If a hole or a flat side cuts this strip off, it says little about the circle. The strips
        // next to it know better, together with those that are further away from here.
        let (mut tries, mut tried) = (0, HashSet::new());
        for next in own.folds.iter().map(|fold| fold.next) {
            if tries == TRIES {
                break;
            }
            if tried.contains(&next) {
                continue;
            }
            let Some(strip) = self.piece(next) else {
                continue;
            };
            tries += 1;
            tried.extend(strip.triangles.iter().copied());
            let onwards = |fold: &&Fold| runs_along(fold) && !own.triangles.contains(&fold.next);
            let fold = strip.folds.iter().find(onwards);
            let fold = fold.or_else(|| strip.folds.iter().find(runs_along));
            let Some(round) = fold.and_then(|fold| self.around_fold(next, &strip, fold, axis))
            else {
                continue;
            };
            if round.triangles.contains(&start) {
                return Some(round);
            }
            elsewhere.extend(round.triangles);
        }
        None
    }

    /// The round side that `strip` and what's across one of its folds are both part of, if they are
    /// and if it runs along `axis`, or nearly.
    fn around_fold(&'a self, start: u32, strip: &Piece, fold: &Fold, axis: DVec3) -> Option<Round> {
        let view = View::new(self, start, fold.ends[0], axis);
        let (beside, _) = self.level(fold.next, 1.0)?;
        let far = [view.far(&strip.triangles)?, view.far(&beside)?];
        let circle = fit(&[far[0], DVec2::ZERO, far[1]])?;
        self.on_circle(view, circle)
    }

    /// The round side around `start` if no fold runs along it. Between a hole and the end of a rod
    /// all of them go to the rim of the hole. But the axis is level with every piece of a round
    /// side, and their corners are on the circle.
    fn around_nearest(&'a self, start: u32, near: &[Piece]) -> Option<Round> {
        /// How much a piece may lean, as a part of its length.
        const LEANS: f64 = 0.01;
        /// Two pieces that face nearly the same way say too little.
        const TURNED: f64 = 0.05;
        let own = near.first()?.facing;
        let level = |axis: DVec3| {
            let level = move |piece: &&Piece| piece.facing.dot(axis).abs() < LEANS;
            near.iter().filter(level)
        };
        let ways = near.iter().map(|piece| own.cross(piece.facing));
        let ways = ways.filter(|way| way.length() > TURNED);
        let guide = ways
            .map(DVec3::normalize)
            .max_by_key(|axis| level(*axis).count())?;
        // All of them together know it better.
        let ways = level(guide).map(|piece| own.cross(piece.facing));
        let axis = ways.map(|way| way * way.dot(guide).signum());
        let axis = axis.sum::<DVec3>().try_normalize()?;
        let on: Vec<_> = level(axis).collect();
        [20, 10, 5].into_iter().find_map(|many| {
            let some = on.get(..many)?.iter();
            let some: Vec<_> = some.flat_map(|p| p.triangles.iter().copied()).collect();
            let view = View::new(self, start, self.corners(start)[0], axis);
            let circle = fit(&view.all_corners(&some))?;
            // They all lean a little the same way, and their corners don't.
            let points = self.points(some.into_iter());
            let (axle, radius) = straighten(&points, view.axle(circle), circle.radius)?;
            let on = |point: &DVec3| axle.off(*point, radius).abs() <= UNROUND;
            if axle.axis.dot(axis) < 0.999 || !points.iter().all(on) {
                return None;
            }
            let middle = DVec2::ZERO;
            let view = View::new(self, start, axle.on, axle.axis);
            self.on_circle(view, Circle { middle, radius })
        })
    }

    /// The corners of triangles. One that they share counts once.
    fn points(&self, triangles: impl Iterator<Item = u32>) -> Vec<DVec3> {
        let mesh = self.surface.mesh();
        let numbers = triangles.flat_map(|triangle| mesh.triangles()[triangle as usize]);
        let numbers: BTreeSet<u32> = numbers.collect();
        let point = |number: u32| {
            let corner = mesh.vertices()[number as usize].map(f64::from);
            DVec3::from(self.place.apply(corner))
        };
        numbers.into_iter().map(point).collect()
    }

    /// The round side where a view starts, if it's about on this circle.
    fn on_circle(&'a self, mut view: View<'a>, circle: Circle) -> Option<Round> {
        let none = HashSet::new();
        // If the numbers in the file were rounded, the first guess can be so rough that it needs
        // more room.
        let first = [1.0, 3.0, 9.0]
            .into_iter()
            .map(|loose| view.grow(circle, loose, &none))
            .find(|first| view.angles(first, circle).len() > LEAST_STRIPS)?;
        let (mut known, mut circle) = view.settle(first, 1.0, &none)?;
        for _ in 0..4 {
            let next = view.straightened(&known, circle)?;
            let (more, now) = next.settle(known.clone(), 1.0, &none)?;
            let (before, done) = (known.len(), more.len() <= known.len());
            if more.len() >= before {
                (view, known, circle) = (next, more, now);
            }
            if done {
                break;
            }
        }

        // If the numbers are exact, what's only near the circle isn't part of it, such as the first
        // piece of a flat side next to a rounded edge.
        let (now, off) = fit_most(view.all_corners(&known))?;
        view.room = (off * 8.0).clamp(EXACT, UNROUND);
        (known, circle) = view.settle(view.grow(now, 1.0, &none), 1.0, &none)?;

        // Other sides can have all their corners on the circle too.
        let mut others = view.others(&known, circle)?;
        if !others.is_empty() {
            (known, circle) = view.settle(view.grow(circle, 1.0, &others), 1.0, &others)?;
        }
        // What's between two strips is sure to be on the circle. Where a round side ends, it may have
        // been cut off anywhere.
        let [between, ends] = view.lines(&known);
        let off = |points: &[DVec2], circle: Circle| {
            let off = points.iter().map(|point| circle.off(*point).abs());
            off.fold(0.0, f64::max)
        };
        // Near a hole hardly any line runs along the axis. Then it takes more corners to be sure, and
        // exact ones.
        let few = different(between.iter().chain(&ends)) < LEAST_STRIPS;
        let sure = view.angles(&known, circle).len() >= LEAST_STRIPS * 2
            && off(&view.all_corners(&known), circle) <= EXACT;
        if few && !sure {
            return None;
        }
        let better = fit(&between).filter(|better| {
            different(between.iter()) == LEAST_STRIPS && off(&between, *better) <= UNROUND
        });
        let sure = if better.is_some() {
            between
        } else {
            view.all_corners(&known)
        };
        if let Some(better) = better {
            circle = better;
            others = view.others(&view.grow(circle, 1.0, &none), circle)?;
            known = view.grow(circle, 1.0, &others);
        }
        let Circle { radius, .. } = circle;

        let strips = self.strips(&known, &view.axle(circle));
        let widest = strips.iter().map(Strip::width).fold(0.0, f64::max);
        let found = view.with_cut_strips(&known, circle, widest, &others)?;
        let angles = view.angles(&found, circle);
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
        // A short piece of a circle says little about how large it is, if its numbers were rounded.
        // This is how far off the radius can be.
        let doubt =
            27.0 * off(&sure, circle) / (turn.min(PI).powi(2) * (angles.len() as f64).sqrt());
        if !even || doubt > UNSURE + radius * UNSURE / 10.0 {
            return None;
        }

        let axle = view.axle(circle);
        let strips = self.strips(&found, &axle);
        // An oval is nearly round in some places. But it gets larger if it's allowed to be less
        // round.
        let (mut more, _) = view.settle(known, 3.0, &others)?;
        let others = view.others(&more, circle)?;
        more.retain(|triangle| !others.contains(triangle));
        let usual = turn / (angles.len() - 1) as f64;
        let real = strips.len() >= LEAST_STRIPS
            && self.area(&more) < self.area(&found) * 1.05
            && !view.goes_on(&found, circle, usual)
            && !self.bends_on(&strips, &axle, radius);
        // Strips next to each other end where the other one starts.
        let arcs = strips.iter().map(|strip| {
            let [low, high] = strip.span;
            let middle = view.turned(strip.from_axis).to_angle();
            let start = (middle + low).rem_euclid(TAU);
            (start, start + high - low)
        });
        real.then(|| Round {
            whole: goes_around(arcs.collect(), ROUNDING * 10.0 / radius),
            triangles: found,
            axis: axle.axis,
            on: axle.on,
            radius,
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

    /// The triangles of strips that aren't really part of this round side.
    fn others(&self, strips: &[Strip], axle: &Axle) -> HashSet<u32> {
        /// One that takes up less than this many degrees makes no difference. Programs that make fine
        /// strips stay below that, so it's mostly a strip next to a hole anyway.
        const SLIGHT: f64 = 12.0;
        /// A line that goes around for this much of a strip's width is across it.
        const ACROSS: f64 = 0.75;
        let mut home: BTreeMap<u32, usize> = BTreeMap::new();
        for (number, strip) in strips.iter().enumerate() {
            home.extend(strip.triangles.iter().map(|triangle| (*triangle, number)));
        }
        let mut widths: Vec<_> = strips
            .iter()
            .map(|strip| (strip.width(), self.area(&strip.triangles)))
            .collect();
        widths.sort_by(|a, b| b.0.total_cmp(&a.0));
        // Half of the strips are at least this wide.
        let usual = widths.get(widths.len() / 2).map_or(0.0, |half| half.0);
        // And half of the area is in strips that are at least this wide. Next to a hole there can be
        // very many narrow ones.
        let mut left = widths.iter().map(|(_, area)| area).sum::<f64>() / 2.0;
        let main = widths.iter().find(|(_, area)| {
            left -= area;
            left <= 0.0
        });
        let main = main.map_or(0.0, |half| half.0);
        let mut others = HashSet::new();
        for (number, strip) in strips.iter().enumerate() {
            let width = strip.width();
            if width < SLIGHT.to_radians() {
                continue;
            }
            // Whether something is beside it, and whether that's about as wide. If so, whether the
            // two lie next to each other around the axis.
            let (mut alone, mut alike, mut in_row) = (true, false, false);
            for triangle in &strip.triangles {
                for side in 0..3 {
                    for next in self.surface.across(*triangle, side) {
                        let Some(other) = home.get(&next).filter(|other| **other != number) else {
                            continue;
                        };
                        alone = false;
                        let other = strips[*other].width();
                        if width <= other * WIDE {
                            let ends = self.ends(*triangle, side).map(|end| end - axle.on);
                            let [a, b] = ends.map(|end| end.reject_from_normalized(axle.axis));
                            alike = true;
                            in_row |= a.angle_between(b) < width.min(other) * ACROSS;
                        }
                    }
                }
            }
            // A flat side is much wider than the strips next to it. The strips of a rod that
            // crosses this one lie above each other here, and they're wider than others.
            let flat = !alone && !alike && width >= usual * 2.0;
            let crosses = alike && !in_row && width > main * WIDE;
            if flat || crosses || width > STRIP.to_radians() * 1.01 {
                others.extend(&strip.triangles);
            }
        }
        others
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

    /// Follows the surface away from the end of a strip, for about as far as the strip is long.
    /// Whether it bends all the way, at least about as gently as the round side itself. A rounded
    /// edge bends more, and a cone doesn't go on bending.
    fn keeps_bending(&self, rim: &Rim<'_>, radius: f64) -> bool {
        const STEPS: usize = 40;
        const AS_FAR: f64 = 0.6;
        /// As far as two coarse steps can turn.
        const MOST: f64 = 2.0 * STRIP;
        let Rim { ends, strip, next } = rim;
        let way = (ends[1] - ends[0]).normalize_or_zero();
        let away = |point: DVec3| (point - ends[0]).reject_from_normalized(way).length();
        let Some(mut next) = *next else {
            return false;
        };
        let mut before = strip.facing;
        let (mut first, mut enough) = (None, strip.length() * AS_FAR);
        let mut seen: HashSet<u32> = HashSet::new();
        for _ in 0..STEPS {
            let Some((piece, facing)) = self.level(next, 1.0) else {
                return false;
            };
            let turned = strip.facing.angle_between(facing).to_degrees();
            if before.angle_between(facing).to_degrees() >= STRIP || turned > MOST {
                return false;
            }
            let corners = piece.iter().flat_map(|triangle| self.corners(*triangle));
            let far = corners.map(away).fold(0.0, f64::max);
            if let Some(first) = first {
                if far >= enough {
                    return turned > first * 1.3
                        && turned > 0.5
                        && away(self.middle(&piece)) / turned.to_radians() >= radius * 0.4;
                }
            } else {
                // Two triangles that make up a square are hardly folded, so one row says too little.
                (first, enough) = (Some(turned), enough.max(far * 1.5));
            }
            // On to what's across the far side.
            seen.extend(&piece);
            let mut best: Option<(f64, u32)> = None;
            for (triangle, side) in self.border(&piece) {
                let [a, b] = self.ends(triangle, side);
                let far = f64::midpoint(away(a), away(b));
                let mut across = self.surface.across(triangle, side);
                if best.is_none_or(|(most, _)| far > most)
                    && let Some(beyond) = across.next().filter(|next| !seen.contains(next))
                {
                    best = Some((far, beyond));
                }
            }
            let Some((_, beyond)) = best else {
                return false;
            };
            (next, before) = (beyond, facing);
        }
        false
    }
}

/// The circle that's closest to these points. `None` if they're in a line.
fn fit(points: &[DVec2]) -> Option<Circle> {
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
    (from.is_finite() && radius.is_finite()).then_some(Circle {
        middle: middle + from,
        radius,
    })
}

/// The circle that most of these points are on, and how far off those usually are. The others can be
/// corners of something else.
fn fit_most(mut points: Vec<DVec2>) -> Option<(Circle, f64)> {
    let mut circle = fit(&points)?;
    let least = points.len() / 2;
    loop {
        let (kept, off) = usual(&points, |point| circle.off(*point));
        if kept.len() < least || kept.len() == points.len() {
            return Some((circle, off));
        }
        circle = fit(&kept)?;
        points = kept;
    }
}

/// The points that aren't much further off than half of them are, and how far that is.
fn usual<P: Copy>(points: &[P], off: impl Fn(&P) -> f64) -> (Vec<P>, f64) {
    let mut all: Vec<f64> = points.iter().map(|point| off(point).abs()).collect();
    if all.is_empty() {
        return (Vec::new(), 0.0);
    }
    let half = all.len() / 2;
    let (_, usual, _) = all.select_nth_unstable_by(half, f64::total_cmp);
    let usual = usual.max(ROUNDING / 2.0);
    let near = points
        .iter()
        .filter(|point| off(point).abs() <= usual * 4.0);
    (near.copied().collect(), usual)
}

/// Moves the axis of a cylinder until these points are as near its surface as they can be, and tells
/// its radius then. `None` if they don't say enough.
fn straighten(points: &[DVec3], axle: Axle, radius: f64) -> Option<(Axle, f64)> {
    const NUMBERS: usize = 5;
    let Axle { on, mut axis } = axle;
    let mut radius = radius;
    // Counting heights from the middle of the points keeps turning and moving apart.
    let middle = points.iter().sum::<DVec3>() / points.len() as f64;
    let mut on = on + axis * (middle - on).dot(axis);
    for _ in 0..8 {
        let (right, up) = axis.any_orthonormal_pair();
        // How the distance of each point changes with each number, as equations for the best change.
        let mut sums = [[0.0; NUMBERS + 1]; NUMBERS];
        let mut tall: f64 = 1e-3;
        for point in points {
            let away = *point - on;
            let height = away.dot(axis);
            let level = away - axis * height;
            let far = level.length();
            let way = level.try_normalize()?;
            let (x, y) = (way.dot(right), way.dot(up));
            let row = [-x, -y, -height * x, -height * y, -1.0, radius - far];
            for i in 0..NUMBERS {
                for j in 0..=NUMBERS {
                    sums[i][j] += row[i] * row[j];
                }
            }
            tall = tall.max(height.abs());
        }
        let [x, y, tilt_x, tilt_y, more] = solve(sums)?;
        on += right * x + up * y;
        axis = (axis + right * tilt_x + up * tilt_y).try_normalize()?;
        radius += more;
        let moved = [x, y, tilt_x * tall, tilt_y * tall, more];
        if moved.iter().all(|change| change.abs() < 1e-9) {
            break;
        }
    }
    (radius.is_finite() && radius > 0.0).then_some((Axle { on, axis }, radius))
}

/// Solves equations with as many unknown numbers. `None` if they leave one open.
fn solve<const N: usize, const M: usize>(mut rows: [[f64; M]; N]) -> Option<[f64; N]> {
    let largest = rows
        .iter()
        .flatten()
        .fold(0.0, |most: f64, v| most.max(v.abs()));
    for column in 0..N {
        let best =
            (column..N).max_by(|a, b| rows[*a][column].abs().total_cmp(&rows[*b][column].abs()))?;
        rows.swap(column, best);
        let head = rows[column];
        if head[column].abs() <= largest * 1e-13 {
            return None;
        }
        for row in rows.iter_mut().skip(column + 1) {
            let share = row[column] / head[column];
            for (value, of) in row.iter_mut().zip(head) {
                *value -= share * of;
            }
        }
    }
    let mut found = [0.0; N];
    for column in (0..N).rev() {
        let known: f64 = (column + 1..N)
            .map(|other| rows[column][other] * found[other])
            .sum();
        found[column] = (rows[column][M - 1] - known) / rows[column][column];
    }
    found.iter().all(|value| value.is_finite()).then_some(found)
}
