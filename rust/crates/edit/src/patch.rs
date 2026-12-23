//! Carries a picture on across triangles that fill a hole.

use std::collections::HashMap;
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

fn facing([a, b, c]: [Point; 3]) -> Point {
    let ([x, y, z], [i, j, k]) = (minus(b, a), minus(c, a));
    let across = [y * k - z * j, z * i - x * k, x * j - y * i];
    let length = dot(across, across).sqrt();
    across.map(|part| if length > 0.0 { part / length } else { 0.0 })
}

/// `places` has the three corners of each triangle in `mesh` that was there before. Adds the ones
/// of the new triangles, which come last. Each carries on the picture of the neighbour that's most
/// in line with it, so nothing shows along the edge they share. Its other edges can be seams, as
/// they were around the hole.
pub fn carry_on(mesh: &Mesh, places: &mut Vec<Place>) {
    let triangles = mesh.triangles();
    let old = places.len() / 3;
    let edges = |[a, b, c]: [u32; 3]| [(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b)));
    let mut around: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for edge in triangles[old..].iter().flat_map(|corners| edges(*corners)) {
        around.entry(edge).or_default();
    }
    for (number, corners) in triangles[..old].iter().enumerate() {
        for edge in edges(*corners) {
            if let Some(neighbours) = around.get_mut(&edge) {
                neighbours.push(number);
            }
        }
    }
    let points =
        |corners: [u32; 3]| corners.map(|corner| mesh.vertices()[corner as usize].map(f64::from));
    for corners in &triangles[old..] {
        let neighbours: Vec<usize> = edges(*corners)
            .iter()
            .flat_map(|edge| around[edge].iter().copied())
            .collect();
        let way = facing(points(*corners));
        let in_line = |number: usize| dot(way, facing(points(triangles[number])));
        let best = neighbours.iter().copied();
        let Some(best) = best.max_by(|a, b| in_line(*a).total_cmp(&in_line(*b))) else {
            places.extend([[0.0; 2]; 3]);
            continue;
        };
        // What a corner has on one of the triangles around it.
        let known = |number: usize, corner: u32| {
            let position = triangles[number].iter().position(|other| *other == corner);
            position.map(|position| places[number * 3 + position])
        };
        let there = [0, 1, 2].map(|position| places[best * 3 + position]);
        let size = [(0, 1), (1, 2), (2, 0)].map(|(a, b)| apart(there[a], there[b]));
        let size = size.into_iter().fold(0.0, f32::max);
        // Whether the picture runs on from the best neighbour to this one, without a seam.
        let joined = |number: usize| {
            let same = |corner: &u32| match (known(best, *corner), known(number, *corner)) {
                (Some(a), Some(b)) => apart(a, b) <= size * 1e-3,
                _ => false,
            };
            corners.iter().any(same)
        };
        let new = corners.map(|corner| {
            if let Some(place) = known(best, corner) {
                return place;
            }
            let point = mesh.vertices()[corner as usize].map(f64::from);
            let beyond = extend(points(triangles[best]), there, point);
            // Where the picture has no seam, its corners are the same on both sides. Being far off
            // means that they only met by chance, but around a sharp turn everything is far off.
            let sharp = in_line(best) < 0.5;
            let fits = |number: &usize| {
                let place = known(*number, corner)?;
                let close = sharp || apart(place, beyond) < size * 0.25;
                (close && joined(*number)).then_some(place)
            };
            let near = neighbours.iter().filter_map(fits);
            let nearest = near.min_by(|a, b| apart(*a, beyond).total_cmp(&apart(*b, beyond)));
            nearest.unwrap_or(beyond)
        });
        places.extend(new);
    }
}

fn apart(a: Place, b: Place) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Where the picture on a triangle would be at a point next to it.
fn extend(corners: [Point; 3], places: [Place; 3], point: Point) -> Place {
    let [a, b, c] = corners;
    let (ab, ac, ap) = (minus(b, a), minus(c, a), minus(point, a));
    let (d00, d01, d11) = (dot(ab, ab), dot(ab, ac), dot(ac, ac));
    let (d20, d21) = (dot(ap, ab), dot(ap, ac));
    let whole = d00 * d11 - d01 * d01;
    if whole <= 0.0 {
        // A triangle without area has no direction to go on in.
        return places[0];
    }
    let v = (d11 * d20 - d01 * d21) / whole;
    let w = (d00 * d21 - d01 * d20) / whole;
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
