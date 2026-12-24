//! How far triangles are apart, and how deep they go into each other.

use crate::relation::{Point, Triangle};

pub fn minus(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Point, b: Point) -> f64 {
    (0..3).map(|axis| a[axis] * b[axis]).sum()
}

fn length(a: Point) -> f64 {
    dot(a, a).sqrt()
}

/// From one point towards another. A share of 1 gets there.
fn towards(from: Point, to: Point, share: f64) -> Point {
    std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * share)
}

/// The way a triangle faces, with length 1. `None` if it has no area.
pub fn facing([a, b, c]: &Triangle) -> Option<Point> {
    let normal = cross(minus(*b, *a), minus(*c, *a));
    let size = length(normal);
    (size > 1e-12).then(|| normal.map(|value| value / size))
}

pub fn middle(triangle: &Triangle) -> Point {
    std::array::from_fn(|axis| triangle.iter().map(|corner| corner[axis]).sum::<f64>() / 3.0)
}

fn sides(triangle: &Triangle) -> [[Point; 2]; 3] {
    let [a, b, c] = *triangle;
    [[a, b], [b, c], [c, a]]
}

fn from_side(point: Point, [from, to]: [Point; 2]) -> f64 {
    let way = minus(to, from);
    let long = dot(way, way);
    let share = if long > 0.0 {
        (dot(minus(point, from), way) / long).clamp(0.0, 1.0)
    } else {
        0.0
    };
    length(minus(point, towards(from, to, share)))
}

/// How far a point is from a triangle.
pub fn from_triangle(point: Point, triangle: &Triangle) -> f64 {
    if let Some(normal) = facing(triangle) {
        let above =
            |[from, to]: [Point; 2]| dot(cross(minus(to, from), minus(point, from)), normal) >= 0.0;
        if sides(triangle).into_iter().all(above) {
            return dot(minus(point, triangle[0]), normal).abs();
        }
    }
    let gaps = sides(triangle).map(|side| from_side(point, side));
    gaps.into_iter().fold(f64::INFINITY, f64::min)
}

fn between_sides([a, b]: [Point; 2], [c, d]: [Point; 2]) -> f64 {
    let (one, other, apart) = (minus(b, a), minus(d, c), minus(a, c));
    let (long, wide, along) = (dot(one, one), dot(other, other), dot(one, other));
    let (p, q) = (dot(one, apart), dot(other, apart));
    let whole = long * wide - along * along;
    // Where they're closest, if both went on forever. Parallel lines are as close anywhere, and
    // then the ends decide.
    if whole > 1e-12 * long * wide {
        let (s, t) = (
            (along * q - p * wide) / whole,
            (long * q - along * p) / whole,
        );
        if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
            return length(minus(towards(a, b, s), towards(c, d, t)));
        }
    }
    let ends = [
        from_side(a, [c, d]),
        from_side(b, [c, d]),
        from_side(c, [a, b]),
        from_side(d, [a, b]),
    ];
    ends.into_iter().fold(f64::INFINITY, f64::min)
}

/// How far two triangles are apart that don't go through each other.
pub fn gap(a: &Triangle, b: &Triangle) -> f64 {
    let mut least = f64::INFINITY;
    for (one, other) in [(a, b), (b, a)] {
        for corner in one {
            least = least.min(from_triangle(*corner, other));
        }
    }
    for one in sides(a) {
        for other in sides(b) {
            least = least.min(between_sides(one, other));
        }
    }
    least
}

/// Whether two triangles clearly have nothing in common but this corner. The others are their other
/// corners. If it's close, the answer is no.
pub fn only_meet_at(corner: Point, one: [Point; 2], other: [Point; 2]) -> bool {
    let away = |ends: [Point; 2]| ends.map(|end| minus(end, corner));
    let (one, other) = (away(one), away(other));
    let way = |[a, b]: [Point; 2]| {
        let sum: Point = std::array::from_fn(|axis| a[axis] + b[axis]);
        let size = length(sum);
        sum.map(|value| value / size)
    };
    // A plane between the two, through that corner. If they're in opposite directions or without
    // size, nothing is clear about it.
    let across = minus(way(one), way(other));
    let clear = |ends: [Point; 2], side: f64| {
        ends.iter().all(|end| {
            let size: f64 = end.iter().map(|value| value.abs()).sum();
            side * dot(*end, across) > 1e-9 * size
        })
    };
    clear(one, 1.0) && clear(other, -1.0)
}

/// How deep two triangles that cross go into each other: how far the one that sticks out the least
/// does so, or how long the line is that they have in common, if that's less.
pub fn depth(a: &Triangle, b: &Triangle) -> f64 {
    let (Some(up), Some(other_up)) = (facing(a), facing(b)) else {
        return 0.0;
    };
    let along = cross(up, other_up);
    let long = length(along);
    if long < 1e-12 {
        return 0.0;
    }
    // How far one sticks out on the side where it does so the least, and which part of the common
    // line it covers.
    let through = |triangle: &Triangle, plane: &Triangle, normal: Point| {
        let height = |corner: Point| dot(minus(corner, plane[0]), normal);
        let mut reach = [0.0_f64; 2];
        let mut covers = [f64::INFINITY, f64::NEG_INFINITY];
        for [from, to] in sides(triangle) {
            let (start, end) = (height(from), height(to));
            reach = [reach[0].max(start), reach[1].max(-start)];
            if (start < 0.0) != (end < 0.0) {
                let place = dot(towards(from, to, start / (start - end)), along) / long;
                covers = [covers[0].min(place), covers[1].max(place)];
            }
        }
        (reach[0].min(reach[1]), covers)
    };
    let (one, [low, high]) = through(a, b, other_up);
    let (other, [start, end]) = through(b, a, up);
    let common = high.min(end) - low.max(start);
    one.min(other).min(common).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-12, "{a} isn't {b}");
    }

    const FLOOR: Triangle = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];

    #[test]
    fn a_point_is_as_far_as_the_nearest_place_on_a_triangle() {
        for (point, expected) in [
            ([1.0, 1.0, 2.0], 2.0),
            ([1.0, 1.0, -3.0], 3.0),
            ([1.0, -2.0, 0.0], 2.0),
            ([-3.0, -4.0, 0.0], 5.0),
            ([4.0, 4.0, 0.0], 8f64.sqrt()),
            ([6.0, 0.0, 1.5], 2.5),
        ] {
            close(from_triangle(point, &FLOOR), expected);
        }
        // Without area it's a line.
        let line = [[0.0; 3], [2.0, 0.0, 0.0], [4.0, 0.0, 0.0]];
        close(from_triangle([3.0, 1.0, 0.0], &line), 1.0);
        close(from_triangle([5.0, 0.0, 0.0], &[[4.0, 0.0, 0.0]; 3]), 1.0);
    }

    #[test]
    fn triangles_are_as_far_apart_as_their_nearest_places() {
        let moved = |[x, y, z]: Point| FLOOR.map(|[a, b, c]| [a + x, b + y, c + z]);
        close(gap(&FLOOR, &moved([0.0, 0.0, 0.25])), 0.25);
        close(gap(&FLOOR, &moved([7.0, 0.0, 4.0])), 5.0);
        close(gap(&FLOOR, &moved([-4.0, 4.0, 0.0])), 0.0);
        // Two sides that pass each other, with no corner near.
        let upright = [[-1.0, -0.5, -9.0], [-1.0, -0.5, 9.0], [-9.0, -9.0, 0.0]];
        close(gap(&FLOOR, &upright), 1.25f64.sqrt());
        let over = [[2.0, -3.0, 1.0], [2.0, 9.0, 1.0], [2.0, 3.0, 9.0]];
        close(gap(&FLOOR, &over), 1.0);
        close(gap(&over, &FLOOR), 1.0);
    }

    #[test]
    fn slices_of_a_cake_only_meet_in_the_middle() {
        let place = |degrees: f64| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            [3.0 + 5.0 * cos, 1.0 + 5.0 * sin, 2.0]
        };
        let slice = |from: f64, to: f64| [place(from), place(to)];
        let middle = [3.0, 1.0, 2.0];
        let meet = |a: [Point; 2], b: [Point; 2]| only_meet_at(middle, a, b);
        for (from, to) in [(20.0, 30.0), (90.0, 100.0), (180.0, 190.0), (350.0, 359.0)] {
            assert!(meet(slice(0.0, 10.0), slice(from, to)), "{from}");
        }
        // The same place, partly the same place, and next to each other.
        for (from, to) in [(0.0, 10.0), (5.0, 15.0), (-5.0, 20.0), (10.0, 20.0)] {
            assert!(!meet(slice(0.0, 10.0), slice(from, to)), "{from}");
        }
        assert!(!meet([middle; 2], slice(0.0, 10.0)));
    }

    #[test]
    fn what_barely_goes_through_is_barely_deep() {
        let wall = |down: f64| [[0.5, 1.0, -down], [2.5, 1.0, -down], [1.5, 1.0, 5.0]];
        close(depth(&FLOOR, &wall(0.001)), 0.001);
        close(depth(&wall(0.5), &FLOOR), 0.5);
        close(depth(&FLOOR, &[[1.0; 3]; 3]), 0.0);
        // Both go far through each other, but they only meet at the very corner.
        let across = |x: f64| [[x, 0.001, -5.0], [x, 0.001, 5.0], [x, -9.0, 0.0]];
        close(depth(&FLOOR, &across(1.0)), 0.001);
        let past = [[0.5, 0.5, -5.0], [0.5, 0.5, 5.0], [9.5, 9.5, 0.0]];
        close(depth(&FLOOR, &past), 4.5f64.sqrt());
        close(depth(&past, &FLOOR), 4.5f64.sqrt());
    }
}
