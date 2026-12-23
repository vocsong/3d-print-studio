//! Finding triangles that belong together on a surface, for painting.

use crate::{
    Mesh, Transform,
    edges::{edges, sides},
    report::{cross, dot, minus, wide},
};
use std::{collections::HashSet, sync::Arc};

type Point = [f64; 3];

/// Where a side has no neighbour, or more than one.
const NOBODY: u32 = u32::MAX;

/// A mesh that knows which of its triangles touch.
pub struct Surface {
    mesh: Arc<Mesh>,
    /// Across each side of each triangle.
    neighbours: Vec<[u32; 3]>,
}

impl Surface {
    pub fn new(mesh: Arc<Mesh>) -> Self {
        let triangles = mesh.triangles();
        let mut neighbours = vec![[NOBODY; 3]; triangles.len()];
        let sides = sides(triangles);
        for edge in edges(&sides) {
            let [one, other] = edge else {
                continue;
            };
            for (from, to) in [(one, other), (other, one)] {
                let [a, b, c] = triangles[from.triangle as usize];
                let same = |(x, y): (u32, u32)| (x.min(y), x.max(y)) == (from.low, from.high);
                let side = [(a, b), (b, c), (c, a)].into_iter().position(same);
                if let Some(side) = side {
                    neighbours[from.triangle as usize][side] = to.triangle;
                }
            }
        }
        Self { mesh, neighbours }
    }

    fn corners(&self, triangle: u32, place: &Transform) -> [Point; 3] {
        let corners = self.mesh.triangles()[triangle as usize];
        corners.map(|corner| place.apply(wide(self.mesh.vertices()[corner as usize])))
    }

    /// `start` and everything that can be reached from it. `goes_on` decides about each step from
    /// one triangle to the next.
    fn spread(&self, start: u32, mut goes_on: impl FnMut(u32, u32) -> bool) -> Vec<u32> {
        let mut found = vec![start];
        let mut seen = HashSet::from([start]);
        let mut next = 0;
        while let Some(&triangle) = found.get(next) {
            next += 1;
            for neighbour in self.neighbours[triangle as usize] {
                if neighbour != NOBODY && !seen.contains(&neighbour) && goes_on(triangle, neighbour)
                {
                    seen.insert(neighbour);
                    found.push(neighbour);
                }
            }
        }
        found
    }

    /// The triangles within `radius` of a point on `start`, without jumping across gaps. The
    /// point and the radius are where `place` puts the mesh.
    pub fn near(&self, start: u32, point: Point, radius: f64, place: &Transform) -> Vec<u32> {
        self.spread(start, |_, next| {
            let nearest = nearest_point(point, self.corners(next, place));
            let away = minus(nearest, point);
            dot(away, away) <= radius * radius
        })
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

/// The point of a triangle that's closest to `point`.
fn nearest_point(point: Point, [a, b, c]: [Point; 3]) -> Point {
    let along = |from: Point, to: Point| {
        let side = minus(to, from);
        let length = dot(side, side);
        let share = if length > 0.0 {
            (dot(minus(point, from), side) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        [0, 1, 2].map(|axis| from[axis] + side[axis] * share)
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
    let sides = [along(a, b), along(b, c), along(c, a)];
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

    #[test]
    fn a_brush_stays_on_the_side_it_touches() {
        let mesh = Arc::new(plate());
        let surface = Surface::new(mesh.clone());
        let start = triangle_at(&mesh, 5.5, 5.5, 2.0);
        let point = [5.5, 5.5, 2.0];
        let near = surface.near(start, point, 1.5, &Transform::IDENTITY);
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
        let fewer = surface.near(start, point, 1.5, &double.unwrap());
        assert!(fewer.len() < near.len() && fewer.len() > 1);
        // Large enough, it goes around the edge.
        let wide = surface.near(start, [5.5, 5.5, 2.0], 7.0, &Transform::IDENTITY);
        assert!(wide.contains(&triangle_at(&mesh, 5.5, 0.5, 0.0)));
        // The loose triangle is close, but it isn't connected.
        assert!(!wide.contains(&(mesh.triangles().len() as u32 - 1)));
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
