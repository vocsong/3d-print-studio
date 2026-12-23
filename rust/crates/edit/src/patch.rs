//! Carries a picture on across triangles that fill a hole.

use std::collections::{HashMap, HashSet};
use studio_mesh::Mesh;

type Point = [f64; 3];
/// Across and down on the picture.
type Place = [f32; 2];

fn minus(a: Point, b: Point) -> Point {
    [0, 1, 2].map(|axis| a[axis] - b[axis])
}

fn dot(a: Point, b: Point) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn cross([x, y, z]: Point, [i, j, k]: Point) -> Point {
    [y * k - z * j, z * i - x * k, x * j - y * i]
}

fn facing([a, b, c]: [Point; 3]) -> Point {
    let across = cross(minus(b, a), minus(c, a));
    let length = dot(across, across).sqrt();
    across.map(|part| if length > 0.0 { part / length } else { 0.0 })
}

fn edges([a, b, c]: [u32; 3]) -> [(u32, u32); 3] {
    [(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b)))
}

/// `places` has the three corners of each triangle in `mesh` that was there before. Adds the ones
/// of the new triangles, which come last.
///
/// If everything around a new triangle agrees where its corners are on the picture, that's where
/// they are. Otherwise there's a seam, so it carries on the picture of the neighbour that's most
/// in line with it. That can only match along the edge they share, as it was before.
pub fn carry_on(mesh: &Mesh, places: &mut Vec<Place>) {
    let triangles = mesh.triangles();
    let old = places.len() / 3;
    // What the old triangles say about each corner. `None` once they disagree.
    let mut said: HashMap<u32, Option<Place>> = HashMap::new();
    let mut beside: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    let wanted: HashSet<u32> = triangles[old..].iter().flatten().copied().collect();
    for corners in &triangles[old..] {
        beside.extend(edges(*corners).map(|edge| (edge, Vec::new())));
    }
    for (number, corners) in triangles[..old].iter().enumerate() {
        for (corner, place) in corners.iter().zip(&places[number * 3..]) {
            if wanted.contains(corner) {
                let known = said.entry(*corner).or_insert(Some(*place));
                *known = known.filter(|known| known == place);
            }
        }
        for edge in edges(*corners) {
            if let Some(neighbours) = beside.get_mut(&edge) {
                neighbours.push(number);
            }
        }
    }
    let point = |corner: u32| mesh.vertices()[corner as usize].map(f64::from);
    for corners in &triangles[old..] {
        let agreed = corners.map(|corner| said.get(&corner).copied().flatten());
        if let [Some(a), Some(b), Some(c)] = agreed {
            places.extend([a, b, c]);
            continue;
        }
        let way = facing(corners.map(point));
        let in_line = |number: &usize| dot(way, facing(triangles[*number].map(point)));
        let neighbours = edges(*corners).map(|edge| beside[&edge].iter().copied());
        let neighbours = neighbours.into_iter().flatten();
        let best = neighbours.max_by(|a, b| in_line(a).total_cmp(&in_line(b)));
        let Some(best) = best else {
            places.extend([[0.0; 2]; 3]);
            continue;
        };
        let there = [0, 1, 2].map(|position| places[best * 3 + position]);
        let new = corners.map(|corner| {
            let shared = triangles[best].iter().position(|other| *other == corner);
            shared.map_or_else(
                || extend(triangles[best].map(point), there, point(corner)),
                |position| there[position],
            )
        });
        places.extend(new);
    }
}

/// Where the picture on a triangle would be at a point next to it.
fn extend([a, b, c]: [Point; 3], places: [Place; 3], point: Point) -> Place {
    let (ab, ac, ap) = (minus(b, a), minus(c, a), minus(point, a));
    let across = cross(ab, ac);
    let area = dot(across, across);
    if area == 0.0 {
        // A triangle without area has no direction to go on in.
        return places[0];
    }
    let v = dot(cross(ap, ac), across) / area;
    let w = dot(cross(ab, ap), across) / area;
    [0, 1].map(|part| {
        let [a, b, c] = places.map(|place| f64::from(place[part]));
        let place = (a + v * (b - a) + w * (c - a)) as f32;
        // Far outside would be as bad as anywhere.
        if place.abs() <= 10_000.0 {
            place
        } else {
            a as f32
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same numbers each time.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }

        fn between(&mut self, low: f64, high: f64) -> f64 {
            low + self.roll() * (high - low)
        }
    }

    const SIDES: [[u32; 4]; 6] = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];

    /// A box, with one of its triangles moved to the end. Triangle `n` is on side `n / 2`.
    fn cuboid(size: Point, last: usize) -> (Vec<Point>, Vec<[u32; 3]>) {
        let corner =
            |n: usize| [0, 1, 2].map(|axis| if n >> axis & 1 == 1 { size[axis] } else { 0.0 });
        let mut triangles: Vec<_> = SIDES
            .iter()
            .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
            .collect();
        let moved = triangles.remove(last);
        triangles.push(moved);
        ((0..8).map(corner).collect(), triangles)
    }

    fn missing(
        size: Point,
        last: usize,
        lay: &dyn Fn(usize, Point) -> Place,
    ) -> (Vec<Place>, Vec<Place>) {
        let (corners, triangles) = cuboid(size, last);
        let mesh = Mesh::new(&corners, &triangles).unwrap();
        let mut sides: Vec<usize> = (0..12).map(|n| n / 2).collect();
        let side = sides.remove(last);
        sides.push(side);
        let place = |(triangle, side): (&[u32; 3], &usize)| {
            triangle.map(|corner| lay(*side, mesh.vertices()[corner as usize].map(f64::from)))
        };
        let whole: Vec<Place> = mesh
            .triangles()
            .iter()
            .zip(&sides)
            .flat_map(place)
            .collect();
        let mut places = whole[..33].to_vec();
        carry_on(&mesh, &mut places);
        (places[33..].to_vec(), whole[33..].to_vec())
    }

    #[test]
    fn a_missing_triangle_shows_what_it_showed_before() {
        let mut dice = Dice(7);
        for round in 0..400 {
            // From a cube to a sheet that's a million times wider than it's thick.
            let mut side =
                || 10f64.powf(dice.between(-3.0, if round % 2 == 0 { 1.0 } else { 6.0 }));
            let size = [side(), side(), side()];
            // Each side has its own part of the picture, turned, stretched and moved at random. Some
            // corners meet by chance, because places are rounded to tenths.
            let maps: Vec<[f64; 8]> = (0..6)
                .map(|_| std::array::from_fn(|_| (dice.between(-1.0, 1.0) * 10.0).round() / 10.0))
                .collect();
            let lay = |side: usize, point: Point| -> Place {
                let [x, y, z] = [0, 1, 2].map(|axis| point[axis] / size[axis]);
                let map = maps[side];
                [
                    (map[0] * x + map[1] * y + map[2] * z + map[3]) as f32,
                    (map[4] * x + map[5] * y + map[6] * z + map[7]) as f32,
                ]
            };
            for last in 0..12 {
                let (found, expected) = missing(size, last, &lay);
                for (found, expected) in found.as_flattened().iter().zip(expected.as_flattened()) {
                    assert!(
                        (found - expected).abs() < 1e-4,
                        "{size:?} {last} {found} {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_picture_without_seams_stays_exactly_whole() {
        let mut dice = Dice(8);
        for _ in 0..100 {
            // Any place for each corner, as long as it's one place.
            let spots: Vec<Place> = (0..8)
                .map(|_| {
                    [
                        dice.between(-3.0, 3.0) as f32,
                        dice.between(-3.0, 3.0) as f32,
                    ]
                })
                .collect();
            let lay = |_: usize, point: Point| {
                let number = (0..3)
                    .filter(|axis| point[*axis] > 0.0)
                    .map(|axis| 1 << axis);
                spots[number.sum::<usize>()]
            };
            for last in 0..12 {
                let (found, expected) = missing([1.0, 2.0, 3.0], last, &lay);
                assert_eq!(found, expected);
            }
        }
    }

    #[test]
    fn nothing_to_go_by_is_no_problem() {
        let corners = [
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [5.0; 3],
            [6.0, 5.0, 5.0],
            [5.0, 6.0, 5.0],
        ];
        let mesh = Mesh::new(&corners, &[[0, 1, 2], [3, 4, 5]]).unwrap();
        let mut places = vec![[0.5; 2]; 3];
        carry_on(&mesh, &mut places);
        assert_eq!(places[3..], [[0.0; 2]; 3]);
        // Beside a triangle without area.
        let flat = [[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        assert_eq!(
            extend(flat, [[0.25; 2], [1.0; 2], [2.0; 2]], [1.0; 3]),
            [0.25; 2]
        );
        let huge = extend(
            [[0.0; 3], [1e-9, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.5; 2], [1.0; 2], [0.5; 2]],
            [1.0, 0.0, 0.0],
        );
        assert_eq!(huge, [0.5; 2]);
    }
}
