//! Finding triangles that belong together on a surface, for painting and measuring.

use crate::{
    Mesh, Transform,
    edges::{edges, sides},
    report::{cross, dot, minus, wide},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

type Point = [f64; 3];

/// Where a side has no neighbour.
const NOBODY: u32 = u32::MAX;
/// Where it has more than one.
const CROWD: u32 = u32::MAX - 1;

/// A mesh that knows which of its triangles touch.
pub struct Surface {
    mesh: Arc<Mesh>,
    /// Across each side of each triangle.
    neighbours: Vec<[u32; 3]>,
    /// Everyone at a side where more than two triangles meet.
    crowds: HashMap<(u32, usize), Arc<[u32]>>,
    /// Whether neighbours face the same way, so the outside is known. In damaged meshes they don't.
    one_way: bool,
}

impl Surface {
    pub fn new(mesh: Arc<Mesh>) -> Self {
        let triangles = mesh.triangles();
        let mut neighbours = vec![[NOBODY; 3]; triangles.len()];
        let mut crowds = HashMap::new();
        let mut one_way = true;
        let sides = sides(triangles);
        for edge in edges(&sides) {
            let crowd: Option<Arc<[u32]>> =
                (edge.len() > 2).then(|| edge.iter().map(|side| side.triangle).collect());
            if let [one, other] = edge {
                // Going around each of them, their shared side is passed in opposite directions.
                one_way &= one.forward != other.forward;
            }
            for (position, from) in edge.iter().enumerate() {
                let [a, b, c] = triangles[from.triangle as usize];
                let same = |(x, y): (u32, u32)| (x.min(y), x.max(y)) == (from.low, from.high);
                let Some(side) = [(a, b), (b, c), (c, a)].into_iter().position(same) else {
                    continue;
                };
                let neighbour = &mut neighbours[from.triangle as usize][side];
                if let Some(crowd) = &crowd {
                    *neighbour = CROWD;
                    crowds.insert((from.triangle, side), crowd.clone());
                } else if let Some(other) = edge.get(1 - position) {
                    *neighbour = other.triangle;
                }
            }
        }
        Self {
            mesh,
            neighbours,
            crowds,
            one_way,
        }
    }

    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }

    /// Everything that's connected to a triangle along one of its sides, which are 0, 1 and 2.
    /// Side 0 goes from its first corner to its second.
    pub fn across(&self, triangle: u32, side: usize) -> impl Iterator<Item = u32> + '_ {
        let neighbour = self.neighbours[triangle as usize][side];
        let crowd = self
            .crowds
            .get(&(triangle, side))
            .filter(|_| neighbour == CROWD);
        let crowd = crowd.into_iter().flat_map(|crowd| crowd.iter().copied());
        let single = Some(neighbour).filter(|one| *one < CROWD);
        single
            .into_iter()
            .chain(crowd)
            .filter(move |one| *one != triangle)
    }

    /// Everything that's connected to a triangle along any of its sides.
    fn around(&self, triangle: u32) -> impl Iterator<Item = u32> + '_ {
        (0..3).flat_map(move |side| self.across(triangle, side))
    }

    /// Where `place` puts a triangle's corners.
    pub fn corners(&self, triangle: u32, place: &Transform) -> [Point; 3] {
        let corners = self.mesh.triangles()[triangle as usize];
        corners.map(|corner| place.apply(wide(self.mesh.vertices()[corner as usize])))
    }

    /// `start` and everything that can be reached from it. `goes_on` decides about each step from
    /// one triangle to the next.
    pub fn spread(&self, start: u32, mut goes_on: impl FnMut(u32, u32) -> bool) -> Vec<u32> {
        let mut found = vec![start];
        let mut seen = HashSet::from([start]);
        let mut next = 0;
        while let Some(&triangle) = found.get(next) {
            next += 1;
            for neighbour in self.around(triangle) {
                if !seen.contains(&neighbour) && goes_on(triangle, neighbour) {
                    seen.insert(neighbour);
                    found.push(neighbour);
                }
            }
        }
        found
    }

    /// The triangles that a round brush covers on its way in a straight line to a point on
    /// `end`, without jumping across gaps. The points and the radius are where `place` puts the
    /// mesh.
    pub fn swept(
        &self,
        end: u32,
        [from, to]: [Point; 2],
        radius: f64,
        place: &Transform,
    ) -> Vec<u32> {
        self.spread(end, |_, next| {
            apart([from, to], self.corners(next, place)) <= radius * radius
        })
    }

    /// The triangles on the way in a straight line from a point on one triangle to a point on
    /// another, if the surface goes on in between, within `room` of that line. `None` if there's a
    /// gap or a step. `looking` is which way whoever drew the line is looking: sides that face away
    /// can't be seen, so the way doesn't go along those.
    pub fn way(
        &self,
        [one, other]: [(u32, Point); 2],
        room: f64,
        looking: Point,
        place: &Transform,
    ) -> Option<Vec<u32>> {
        let line = [one.1, other.1];
        // Positive for one side, negative for the other. `None` without any area, apart from what
        // rounding makes of that.
        let facing = |triangle: u32| {
            let [a, b, c] = self.corners(triangle, place);
            let (ab, ac) = (minus(b, a), minus(c, a));
            let across = cross(ab, ac);
            let none = (dot(ab, ab) + dot(ac, ac)) * 1e-9;
            (dot(across, across) > none * none).then(|| dot(across, looking))
        };
        // Which of the two is the outside depends on the mesh. If the ends don't agree, there's
        // no telling.
        let ends = [one.0, other.0].map(|end| facing(end).unwrap_or(0.0));
        let known = self.one_way && ends[0] * ends[1] > 0.0;
        let seen = |triangle| !known || facing(triangle).is_none_or(|side| side * ends[0] > 0.0);

        let mut came_from = HashMap::from([(other.0, other.0)]);
        let mut waiting = VecDeque::from([other.0]);
        while let Some(triangle) = waiting.pop_front() {
            if triangle == one.0 {
                let mut way = vec![triangle];
                while way.last() != Some(&other.0) {
                    way.push(came_from[&way[way.len() - 1]]);
                }
                return Some(way);
            }
            for next in self.around(triangle) {
                let near = || apart(line, self.corners(next, place)) <= room * room;
                if !came_from.contains_key(&next) && seen(next) && near() {
                    came_from.insert(next, triangle);
                    waiting.push_back(next);
                }
            }
        }
        None
    }

    /// The area around `start` where the surface never turns by more than `degrees` from one
    /// triangle to the next.
    pub fn smooth(&self, start: u32, degrees: f64, place: &Transform) -> Vec<u32> {
        let least = degrees.to_radians().cos() - 1e-9;
        let facing = |triangle: u32| {
            let [a, b, c] = self.corners(triangle, place);
            let across = cross(minus(b, a), minus(c, a));
            let length = dot(across, across).sqrt();
            // A triangle without area doesn't face anywhere, so it doesn't stop anything.
            (length > 0.0).then(|| across.map(|part| part / length))
        };
        self.spread(start, |from, to| match (facing(from), facing(to)) {
            (Some(from), Some(to)) => dot(from, to) >= least,
            _ => true,
        })
    }

    /// Everything that's connected to `start`.
    pub fn piece(&self, start: u32) -> Vec<u32> {
        self.spread(start, |_, _| true)
    }
}

fn along(from: Point, to: Point, share: f64) -> Point {
    [0, 1, 2].map(|axis| from[axis] + (to[axis] - from[axis]) * share)
}

/// The square of how far a line between two points is from a triangle.
fn apart(line: [Point; 2], triangle: [Point; 3]) -> f64 {
    let square = |a: Point, b: Point| {
        let away = minus(a, b);
        dot(away, away)
    };
    let ends = line.map(|end| square(end, nearest_point(end, triangle)));
    let nearest_end = ends[0].min(ends[1]);
    if line[0] == line[1] {
        return nearest_end;
    }
    if crosses(line, triangle) {
        return 0.0;
    }
    let [a, b, c] = triangle;
    [[a, b], [b, c], [c, a]]
        .into_iter()
        .map(|side| {
            let [on_line, on_side] = nearest_points(line, side);
            square(on_line, on_side)
        })
        .fold(nearest_end, f64::min)
}

/// Whether a line between two points goes through a triangle.
fn crosses([from, to]: [Point; 2], [a, b, c]: [Point; 3]) -> bool {
    let (way, ab, ac) = (minus(to, from), minus(b, a), minus(c, a));
    let across = cross(way, ac);
    let facing = dot(ab, across);
    if facing == 0.0 {
        return false;
    }
    let start = minus(from, a);
    let around = cross(start, ab);
    let (u, v) = (dot(start, across) / facing, dot(way, around) / facing);
    let share = dot(ac, around) / facing;
    u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&share)
}

/// The points of two lines that are closest to each other.
fn nearest_points([a, b]: [Point; 2], [c, d]: [Point; 2]) -> [Point; 2] {
    let (one, other, start) = (minus(b, a), minus(d, c), minus(a, c));
    let (long, wide, both) = (dot(one, one), dot(other, other), dot(one, other));
    let (ahead, beside) = (dot(one, start), dot(other, start));
    // For parallel lines any place will do.
    let whole = long * wide - both * both;
    let share = if whole > 0.0 {
        ((both * beside - ahead * wide) / whole).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let across = if wide > 0.0 {
        ((both * share + beside) / wide).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let share = if long > 0.0 {
        ((both * across - ahead) / long).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [along(a, b, share), along(c, d, across)]
}

/// The point of a triangle that's closest to `point`.
fn nearest_point(point: Point, [a, b, c]: [Point; 3]) -> Point {
    let on_side = |from: Point, to: Point| {
        let side = minus(to, from);
        let length = dot(side, side);
        let share = if length > 0.0 {
            (dot(minus(point, from), side) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        along(from, to, share)
    };
    let (ab, ac, ap) = (minus(b, a), minus(c, a), minus(point, a));
    let (d00, d01, d11) = (dot(ab, ab), dot(ab, ac), dot(ac, ac));
    let (d20, d21) = (dot(ap, ab), dot(ap, ac));
    let whole = d00 * d11 - d01 * d01;
    if whole > 0.0 {
        let v = (d11 * d20 - d01 * d21) / whole;
        let w = (d00 * d21 - d01 * d20) / whole;
        if v >= 0.0 && w >= 0.0 && v + w <= 1.0 {
            // Straight below the point.
            return [0, 1, 2].map(|axis| a[axis] + v * ab[axis] + w * ac[axis]);
        }
    }
    let away = |found: &Point| {
        let away = minus(*found, point);
        dot(away, away)
    };
    let sides = [on_side(a, b), on_side(b, c), on_side(c, a)];
    let nearest = sides.into_iter().min_by(|x, y| away(x).total_cmp(&away(y)));
    nearest.unwrap_or(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box of 10 × 10 × 2 mm with its top and bottom cut into 1 mm squares, and a separate
    /// triangle just above it.
    fn plate() -> Mesh {
        let mut corners = Vec::new();
        let mut triangles = Vec::new();
        let mut add = |face: [Point; 4]| {
            let first = corners.len() as u32;
            corners.extend(face);
            triangles.push([first, first + 1, first + 2]);
            triangles.push([first, first + 2, first + 3]);
        };
        for (x, y) in (0..10).flat_map(|x| (0..10).map(move |y| (f64::from(x), f64::from(y)))) {
            let (i, j) = (x + 1.0, y + 1.0);
            add([[x, y, 2.0], [i, y, 2.0], [i, j, 2.0], [x, j, 2.0]]);
            add([[x, y, 0.0], [x, j, 0.0], [i, j, 0.0], [i, y, 0.0]]);
        }
        for n in 0..10 {
            let (n, m) = (f64::from(n), f64::from(n + 1));
            add([[n, 0.0, 0.0], [m, 0.0, 0.0], [m, 0.0, 2.0], [n, 0.0, 2.0]]);
            add([
                [m, 10.0, 0.0],
                [n, 10.0, 0.0],
                [n, 10.0, 2.0],
                [m, 10.0, 2.0],
            ]);
            add([[0.0, m, 0.0], [0.0, n, 0.0], [0.0, n, 2.0], [0.0, m, 2.0]]);
            add([
                [10.0, n, 0.0],
                [10.0, m, 0.0],
                [10.0, m, 2.0],
                [10.0, n, 2.0],
            ]);
        }
        let last = corners.len() as u32;
        corners.extend([[4.0, 4.0, 2.1], [6.0, 4.0, 2.1], [5.0, 6.0, 2.1]]);
        triangles.push([last, last + 1, last + 2]);
        Mesh::new(&corners, &triangles).unwrap()
    }

    fn triangle_at(mesh: &Mesh, x: f32, y: f32, z: f32) -> u32 {
        let near = |corners: [[f32; 3]; 3]| {
            let middle = [0, 1, 2].map(|axis| corners.iter().map(|c| c[axis]).sum::<f32>() / 3.0);
            (middle[0] - x).abs() < 0.5 && (middle[1] - y).abs() < 0.5 && middle[2] == z
        };
        mesh.corners().position(near).unwrap() as u32
    }

    impl Surface {
        /// A triangle with this point on it.
        fn under(&self, point: Point) -> u32 {
            let mut all = 0..self.neighbours.len() as u32;
            let here = |triangle: &u32| {
                let corners = self.corners(*triangle, &Transform::IDENTITY);
                apart([point; 2], corners) < 1e-20
            };
            all.find(here).unwrap()
        }
    }

    #[test]
    fn a_brush_stays_on_the_side_it_touches() {
        let mesh = Arc::new(plate());
        let surface = Surface::new(mesh.clone());
        let start = triangle_at(&mesh, 5.5, 5.5, 2.0);
        let point = [5.5, 5.5, 2.0];
        let near = surface.swept(start, [point; 2], 1.5, &Transform::IDENTITY);
        for triangle in &near {
            let corners = mesh.corners().nth(*triangle as usize).unwrap();
            assert!(corners.iter().all(|corner| corner[2] == 2.0), "{corners:?}");
        }
        // Between a circle of 1.5 mm and one that's a square's diagonal wider.
        let area = near.len() as f64 / 2.0;
        assert!(area > 7.0 && area < 26.0, "{area}");
        // Twice as large on the plate, the same brush covers fewer triangles.
        let double = Transform::new([
            [2.0, 0.0, 0.0, 0.0],
            [0.0, 2.0, 0.0, 0.0],
            [0.0, 0.0, 2.0, 0.0],
        ]);
        let point = point.map(|part| part * 2.0);
        let fewer = surface.swept(start, [point; 2], 1.5, &double.unwrap());
        assert!(fewer.len() < near.len() && fewer.len() > 1);
        // Large enough, it goes around the edge.
        let wide = surface.swept(start, [[5.5, 5.5, 2.0]; 2], 7.0, &Transform::IDENTITY);
        assert!(wide.contains(&triangle_at(&mesh, 5.5, 0.5, 0.0)));
        // The loose triangle is close, but it isn't connected.
        assert!(!wide.contains(&(mesh.triangles().len() as u32 - 1)));
    }

    #[test]
    fn a_quick_stroke_covers_everything_on_its_way() {
        let mesh = Arc::new(plate());
        let surface = Surface::new(mesh.clone());
        let line = [[0.5, 5.4, 2.0], [9.5, 5.6, 2.0]];
        let end = surface.under(line[1]);
        let stroke = surface.swept(end, line, 0.01, &Transform::IDENTITY);
        for x in 0..10 {
            let square = stroke.iter().filter(|triangle| {
                let corners = mesh.corners().nth(**triangle as usize).unwrap();
                let left = corners.iter().map(|corner| corner[0]).fold(10.0, f32::min);
                left == x as f32
            });
            assert!((1..=2).contains(&square.count()), "{x}");
        }
        // The same as many small dabs, as long as those are close together.
        let mut dabs = HashSet::new();
        for step in 0..=9000 {
            let point = along(line[0], line[1], f64::from(step) / 9000.0);
            let start = surface.under(point);
            dabs.extend(surface.swept(start, [point; 2], 0.01, &Transform::IDENTITY));
        }
        assert_eq!(dabs, stroke.into_iter().collect());
    }

    #[test]
    fn the_way_goes_on_however_steep_it_is_but_not_across_a_gap_or_out_of_sight() {
        // A tall wall, a floor, and a flat top, as one sheet that's folded like a step.
        let (mut corners, mut triangles) = (Vec::new(), Vec::new());
        let mut add = |face: [Point; 4]| {
            let first = corners.len() as u32;
            corners.extend(face);
            triangles.extend([[first, first + 1, first + 2], [first, first + 2, first + 3]]);
        };
        for n in 0..20 {
            let (low, high) = (f64::from(n), f64::from(n + 1));
            add([
                [low, 0.0, 20.0],
                [high, 0.0, 20.0],
                [high, 9.0, 20.0],
                [low, 9.0, 20.0],
            ]);
            add([
                [20.0, 0.0, low],
                [20.0, 9.0, low],
                [20.0, 9.0, high],
                [20.0, 0.0, high],
            ]);
            let (near, far) = (20.0 + low, 20.0 + high);
            add([
                [near, 0.0, 0.0],
                [far, 0.0, 0.0],
                [far, 9.0, 0.0],
                [near, 9.0, 0.0],
            ]);
        }
        let surface = Surface::new(Arc::new(Mesh::new(&corners, &triangles).unwrap()));
        let way = |from: Point, to: Point, room: f64, looking: Point| {
            let ends = [from, to].map(|point| (surface.under(point), point));
            surface.way(ends, room, looking, &Transform::IDENTITY)
        };
        let ahead = [-1.0, 0.0, -1.0];
        // Straight up the wall, almost all of it: 19 squares of two triangles.
        let up = way([20.0, 4.0, 0.5], [20.0, 5.0, 19.5], 0.01, ahead).unwrap();
        assert!((20..=40).contains(&up.len()), "{up:?}");
        // Over the edge, by a little.
        assert!(way([19.95, 4.0, 20.0], [20.0, 4.0, 19.5], 0.1, ahead).is_some());
        // From the edge to the floor behind the step, past the wall that can't be seen.
        assert!(way([19.9, 4.0, 20.0], [30.0, 4.0, 0.0], 0.1, ahead).is_none());
        assert!(way([22.0, 4.0, 0.0], [38.0, 4.0, 0.0], 0.1, ahead).is_some());
        // Seen from just behind the wall, the line from its top to its foot runs along it. Nobody
        // can see it from there.
        let (top, foot) = ([19.9, 4.0, 20.0], [20.1, 4.0, 0.0]);
        assert!(way(top, foot, 0.2, [0.01, 0.0, -1.0]).is_none());
        assert!(way(top, foot, 0.2, [-0.01, 0.0, -1.0]).is_some());
    }

    /// Damaged meshes have triangles that face the wrong way, or have no area. Those can't be told
    /// from hidden ones, but they don't leave a gap.
    #[test]
    fn the_way_goes_on_through_a_damaged_wall() {
        // Rounding gives a triangle without area some direction, which depends on how it's turned.
        let turn = |angle: f64| {
            let ((sin, cos), (up, out)) = (angle.sin_cos(), (angle * 1.7).sin_cos());
            Transform::new([
                [cos, -sin * out, sin * up, 5.0],
                [sin, cos * out, -cos * up, 7.0],
                [0.0, up, out, 9.0],
            ])
            .unwrap()
        };
        // A wall of ten squares above each other. A line across it is there twice, as the long side
        // of a triangle without area.
        for (reversed, flat) in [
            (None, None),
            (Some(7), None),
            (None, Some(4)),
            (Some(2), Some(6)),
        ] {
            let mut corners: Vec<Point> = Vec::new();
            let mut triangles = Vec::new();
            for step in 0..=10u32 {
                let up = f64::from(step);
                corners.extend([[0.0, 0.0, up], [3.0, 0.0, up], [1.7, 0.0, up]]);
            }
            for step in 0..10u32 {
                let at = |level: u32, corner: u32| (step + level) * 3 + corner;
                let below = if flat == Some(step) {
                    // The square above starts from the middle corner, so a gap is filled by this.
                    triangles.push([at(0, 0), at(0, 1), at(0, 2)]);
                    vec![
                        [at(0, 0), at(0, 2), at(1, 1)],
                        [at(0, 2), at(0, 1), at(1, 1)],
                    ]
                } else {
                    vec![[at(0, 0), at(0, 1), at(1, 1)]]
                };
                triangles.extend(below);
                let above = [at(0, 0), at(1, 1), at(1, 0)];
                let [a, b, c] = above;
                triangles.push(if reversed == Some(step) {
                    [a, c, b]
                } else {
                    above
                });
            }
            let surface = Surface::new(Arc::new(Mesh::new(&corners, &triangles).unwrap()));
            for place in (0..12).map(|step| turn(f64::from(step) * 0.5)) {
                let to = |point: Point| place.apply(point);
                let (low, high) = ([1.0, 0.0, 0.1], [2.0, 0.0, 9.9]);
                let ends = [low, high].map(|point| (surface.under(point), to(point)));
                // Seen from the front, a little from above.
                let looking = minus(to([0.0, 1.0, -0.1]), to([0.0; 3]));
                let way = surface.way(ends, 0.01, looking, &place);
                assert!(way.is_some(), "{reversed:?} {flat:?}");
            }
        }
    }

    /// Two blocks that share one edge, as slicers and scanners write them.
    #[test]
    fn a_piece_goes_on_where_more_than_two_triangles_meet() {
        let block = |x: f64, y: f64| {
            let corner = move |n: usize| {
                [
                    x + (n & 1) as f64,
                    y + (n >> 1 & 1) as f64,
                    (n >> 2 & 1) as f64,
                ]
            };
            let sides = [
                [0, 2, 3, 1],
                [4, 5, 7, 6],
                [0, 1, 5, 4],
                [2, 6, 7, 3],
                [0, 4, 6, 2],
                [1, 3, 7, 5],
            ];
            sides.map(|side| side.map(corner))
        };
        let (mut corners, mut triangles) = (Vec::new(), Vec::new());
        for side in [block(0.0, 0.0), block(1.0, 1.0)].concat() {
            let first = corners.len() as u32;
            corners.extend(side);
            triangles.extend([[first, first + 1, first + 2], [first, first + 2, first + 3]]);
        }
        let mesh = Arc::new(Mesh::new(&corners, &triangles).unwrap());
        assert_eq!((mesh.pieces().len(), triangles.len()), (1, 24));
        let surface = Surface::new(mesh);
        for start in 0..24 {
            assert_eq!(surface.piece(start).len(), 24);
        }
    }

    /// Compares with trying 2,000 points along the line.
    #[test]
    fn a_line_and_a_triangle_are_this_far_apart() {
        // The same made-up numbers every time.
        let mut state = 7u64;
        let mut number = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % 41) as f64 / 4.0 - 5.0
        };
        let mut crossed = 0;
        for _ in 0..3000 {
            let mut point = || [number(), number(), number()];
            let (line, triangle) = ([point(), point()], [point(), point(), point()]);
            let steps = (0..=2000).map(|step| {
                let point = along(line[0], line[1], f64::from(step) / 2000.0);
                let away = minus(nearest_point(point, triangle), point);
                dot(away, away).sqrt()
            });
            let tried = steps.fold(f64::INFINITY, f64::min);
            let found = apart(line, triangle).sqrt();
            // Half a step is as far as trying can be off.
            let step = dot(minus(line[1], line[0]), minus(line[1], line[0])).sqrt() / 4000.0;
            assert!(
                found <= tried + 1e-9 && tried <= found + step + 1e-9,
                "{line:?} {triangle:?}: {found}, {tried}"
            );
            crossed += usize::from(found == 0.0);
        }
        assert!(crossed > 100, "{crossed}");
    }

    #[test]
    fn a_smooth_area_ends_where_the_surface_turns() {
        let mesh = Arc::new(plate());
        let surface = Surface::new(mesh.clone());
        let start = triangle_at(&mesh, 0.5, 9.5, 2.0);
        let area = |degrees| surface.smooth(start, degrees, &Transform::IDENTITY).len();
        assert_eq!((area(0.0), area(89.0)), (200, 200));
        assert_eq!(area(90.0), 480);
        assert_eq!(surface.piece(start).len(), 480);
        assert_eq!(surface.piece(480), [480]);
    }

    #[test]
    fn the_nearest_point_is_on_the_triangle() {
        let triangle = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
        for (point, nearest) in [
            ([1.0, 1.0, 5.0], [1.0, 1.0, 0.0]),
            ([-3.0, -1.0, 2.0], [0.0, 0.0, 0.0]),
            ([9.0, -1.0, 0.0], [4.0, 0.0, 0.0]),
            ([3.0, 3.0, 0.0], [2.0, 2.0, 0.0]),
            ([-1.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
        ] {
            assert_eq!(nearest_point(point, triangle), nearest, "{point:?}");
        }
        // Without area it's a line, or a dot.
        let line = [[0.0; 3], [2.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
        assert_eq!(nearest_point([1.5, 1.0, 0.0], line), [1.5, 0.0, 0.0]);
        assert_eq!(nearest_point([1.0; 3], [[2.0; 3]; 3]), [2.0; 3]);
    }
}
