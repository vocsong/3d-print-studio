//! How two triangles relate. Every decision is exact, however close it is: rounding could turn two
//! parts that just touch into parts that overlap.

use robust::{Coord, Coord3D, orient2d, orient3d};
use std::cmp::Ordering;

pub type Point = [f64; 3];
pub type Triangle = [Point; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Relation {
    Apart,
    /// One goes through the other.
    Crossing,
    /// They're in one plane and cover some of the same area.
    Overlap,
    /// They have a line or a point in common, but don't go through each other.
    Touch(Touch),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Touch {
    /// Along a line, rather than at a point.
    pub line: bool,
    /// They're in one plane.
    pub flat: bool,
}

const LINE: Relation = Relation::Touch(Touch {
    line: true,
    flat: false,
});
const POINT: Relation = Relation::Touch(Touch {
    line: false,
    flat: false,
});
const FLAT_LINE: Relation = Relation::Touch(Touch {
    line: true,
    flat: true,
});
const FLAT_POINT: Relation = Relation::Touch(Touch {
    line: false,
    flat: true,
});

fn sign(value: f64) -> i8 {
    match value.partial_cmp(&0.0) {
        Some(Ordering::Greater) => 1,
        Some(Ordering::Less) => -1,
        _ => 0,
    }
}

/// Which side of a triangle's plane a point is on: 1 is where the triangle's corners go around
/// counterclockwise.
fn side(triangle: &Triangle, point: &Point) -> i8 {
    // Neighbours share corners all the time, and that's the slowest case for the library.
    if triangle.contains(point) {
        return 0;
    }
    let [a, b, c] = triangle;
    let [a, b, c, d] = [a, b, c, point].map(|&[x, y, z]| Coord3D { x, y, z });
    // The library counts the other way.
    -sign(orient3d(a, b, c, d))
}

/// An end of the line that a triangle has in common with a plane: where this side of the triangle
/// meets it. The numbers say on which side of the plane its corners are.
#[derive(Clone, Copy)]
struct End {
    corners: [Point; 2],
    sides: [i8; 2],
}

/// The line that a triangle has in common with a plane.
struct Cut {
    first: End,
    second: End,
    /// The first corner's side. Which end comes first along the line depends on it.
    turn: i8,
    /// Whether the line goes through the triangle, rather than along its rim.
    inside: bool,
}

fn cut(triangle: &Triangle, sides: [i8; 3]) -> Option<Cut> {
    let (low, high) = (sides.iter().min()?, sides.iter().max()?);
    if *low > 0 || *high < 0 {
        return None;
    }
    // The corner that's on its own side. A corner in the plane only counts if the triangle doesn't
    // reach further.
    let alone = |corner: &usize| {
        let others = [1, 2].map(|step| sides[(corner + step) % 3]);
        others.iter().all(|other| other * sides[*corner] <= 0)
    };
    let corner = (0..3)
        .find(|corner| sides[*corner] != 0 && alone(corner))
        .or_else(|| (0..3).find(|corner| sides[*corner] == 0))?;
    let end = |other: usize| End {
        corners: [triangle[corner], triangle[other]],
        sides: [sides[corner], sides[other]],
    };
    Some(Cut {
        first: end((corner + 1) % 3),
        second: end((corner + 2) % 3),
        turn: sides[corner],
        inside: *low < 0 && *high > 0,
    })
}

/// How the end on the first triangle compares with the one on the second, along the line where
/// their planes meet. That line's direction is the first normal times the second.
fn compare(one: End, other: End) -> Ordering {
    let [p, q] = one.corners;
    let [r, s] = other.corners;
    // The two lines through the ends are apart by an amount whose sign is this product.
    let apart = side(&[p, q, r], &s);
    let turns = (other.sides[1] - other.sides[0]).signum() * (one.sides[1] - one.sides[0]).signum();
    // Positive if the other one comes later.
    0.cmp(&(apart * turns))
}

pub fn relation(a: &Triangle, b: &Triangle) -> Relation {
    let b_sides = [0, 1, 2].map(|corner| side(a, &b[corner]));
    if b_sides == [1; 3] || b_sides == [-1; 3] {
        return Relation::Apart;
    }
    if b_sides == [0; 3] {
        return in_one_plane(a, b);
    }
    let a_sides = [0, 1, 2].map(|corner| side(b, &a[corner]));
    if a_sides == [0; 3] {
        // The second one is flattened to a line, so it has no surface.
        return Relation::Apart;
    }
    let (Some(of_a), Some(of_b)) = (cut(a, a_sides), cut(b, b_sides)) else {
        return Relation::Apart;
    };
    let ordered = |cut: &Cut, forward: bool| {
        if (cut.turn > 0) == forward {
            [cut.second, cut.first]
        } else {
            [cut.first, cut.second]
        }
    };
    let [a_low, a_high] = ordered(&of_a, true);
    let [b_low, b_high] = ordered(&of_b, false);
    let (before, after) = (compare(a_low, b_high), compare(a_high, b_low));
    if before == Ordering::Greater || after == Ordering::Less {
        return Relation::Apart;
    }
    // A triangle that only touches the plane with a corner has no line there.
    let has_line = |cut: &Cut| cut.turn != 0;
    let line = before == Ordering::Less
        && after == Ordering::Greater
        && has_line(&of_a)
        && has_line(&of_b);
    match line {
        false => POINT,
        true if of_a.inside && of_b.inside => Relation::Crossing,
        true => LINE,
    }
}

type Flat = [f64; 2];

fn turn(a: Flat, b: Flat, c: Flat) -> i8 {
    let [a, b, c] = [a, b, c].map(|[x, y]| Coord { x, y });
    sign(orient2d(a, b, c))
}

/// Counterclockwise, or `None` if it's flattened to a line.
fn wound([a, b, c]: [Flat; 3]) -> Option<[Flat; 3]> {
    match turn(a, b, c) {
        0 => None,
        1 => Some([a, b, c]),
        _ => Some([a, c, b]),
    }
}

fn in_one_plane(a: &Triangle, b: &Triangle) -> Relation {
    // Seen along the axis that shows the most of it. That keeps what touches and what doesn't.
    let seen = [[1, 2], [2, 0], [0, 1]].map(|[i, j]| a.map(|corner| [corner[i], corner[j]]));
    let area = |[p, q, r]: &[Flat; 3]| {
        ((q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])).abs()
    };
    let along = (0..3).max_by(|x, y| area(&seen[*x]).total_cmp(&area(&seen[*y])));
    let along = along.unwrap_or(2);
    let [i, j] = [[1, 2], [2, 0], [0, 1]][along];
    let flat = b.map(|corner| [corner[i], corner[j]]);
    let (Some(a), Some(b)) = (wound(seen[along]), wound(flat)) else {
        return Relation::Apart;
    };

    let mut touching = None;
    for (own, other) in [(a, b), (b, a)] {
        for corner in 0..3 {
            let (start, end) = (own[corner], own[(corner + 1) % 3]);
            let sides = other.map(|point| turn(start, end, point));
            match sides.iter().max() {
                Some(-1) => return Relation::Apart,
                Some(0) => touching = touching.or(Some((start, end, other, sides))),
                _ => {}
            }
        }
    }
    let Some((start, end, other, sides)) = touching else {
        // No side of either has the other one behind it.
        return Relation::Overlap;
    };
    // All they have in common is on that side's line.
    let axis = usize::from(start[0] == end[0]);
    let on_line = other.iter().zip(sides).filter(|(_, side)| *side == 0);
    let on_line = on_line.map(|(point, _)| point[axis]);
    let (low, high) = on_line.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), place| {
        (low.min(place), high.max(place))
    });
    let low = low.max(start[axis].min(end[axis]));
    let high = high.min(start[axis].max(end[axis]));
    match low.partial_cmp(&high) {
        Some(Ordering::Less) => FLAT_LINE,
        Some(Ordering::Equal) => FLAT_POINT,
        _ => Relation::Apart,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_bigint::BigInt;
    use std::collections::HashMap;

    type Whole = [i64; 3];
    /// A fraction with a positive lower half.
    type Fraction = (BigInt, BigInt);

    fn minus(a: Whole, b: Whole) -> Whole {
        [0, 1, 2].map(|axis| a[axis] - b[axis])
    }

    fn cross(a: Whole, b: Whole) -> Whole {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn dot(a: Whole, b: Whole) -> i64 {
        (0..3).map(|axis| a[axis] * b[axis]).sum()
    }

    fn less(a: &Fraction, b: &Fraction) -> bool {
        &a.0 * &b.1 < &b.0 * &a.1
    }

    /// The same answer worked out another way, step by step as the Python version does it: with
    /// whole numbers, and with fractions for where lines cross.
    fn by_fractions(a: [Whole; 3], b: [Whole; 3]) -> Relation {
        let normal = |t: [Whole; 3]| cross(minus(t[1], t[0]), minus(t[2], t[0]));
        let (na, nb) = (normal(a), normal(b));
        if na == [0; 3] || nb == [0; 3] {
            return Relation::Apart;
        }
        let sides = |t: [Whole; 3], n: Whole, from: Whole| t.map(|p| dot(n, minus(p, from)));
        let (sa, sb) = (sides(a, nb, b[0]), sides(b, na, a[0]));
        let line = cross(na, nb);
        if line == [0; 3] {
            return if sb == [0; 3] {
                flat_by_values(a, b, na)
            } else {
                Relation::Apart
            };
        }
        let axis = (0..3).find(|axis| line[*axis] != 0).unwrap();
        let interval = |t: [Whole; 3], s: [i64; 3]| {
            let mut ends: Vec<Fraction> = Vec::new();
            for i in 0..3 {
                let j = (i + 1) % 3;
                if s[i] == 0 {
                    ends.push((t[i][axis].into(), 1.into()));
                }
                if s[i] * s[j] < 0 {
                    let (wi, wj) = (s[j].abs(), s[i].abs());
                    let top = BigInt::from(wi) * t[i][axis] + BigInt::from(wj) * t[j][axis];
                    ends.push((top, (wi + wj).into()));
                }
            }
            let low = ends
                .iter()
                .cloned()
                .reduce(|a, b| if less(&b, &a) { b } else { a })?;
            let high = ends
                .into_iter()
                .reduce(|a, b| if less(&a, &b) { b } else { a })?;
            Some((low, high))
        };
        let (Some((alo, ahi)), Some((blo, bhi))) = (interval(a, sa), interval(b, sb)) else {
            return Relation::Apart;
        };
        let low = if less(&alo, &blo) { blo } else { alo };
        let high = if less(&ahi, &bhi) { ahi } else { bhi };
        let through = |s: [i64; 3]| s.iter().any(|v| *v < 0) && s.iter().any(|v| *v > 0);
        if less(&high, &low) {
            Relation::Apart
        } else if !less(&low, &high) {
            POINT
        } else if through(sa) && through(sb) {
            Relation::Crossing
        } else {
            LINE
        }
    }

    fn flat_by_values(a: [Whole; 3], b: [Whole; 3], normal: Whole) -> Relation {
        let along = (0..3).max_by_key(|axis| normal[*axis].abs()).unwrap();
        let [i, j] = [[1, 2], [0, 2], [0, 1]][along];
        let (a, b) = (a.map(|p| [p[i], p[j]]), b.map(|p| [p[i], p[j]]));
        let value = |s: [i64; 2], e: [i64; 2], p: [i64; 2]| {
            (e[0] - s[0]) * (p[1] - s[1]) - (e[1] - s[1]) * (p[0] - s[0])
        };
        for t in [a, b] {
            for k in 0..3 {
                let (s, e) = (t[k], t[(k + 1) % 3]);
                let (va, vb) = (a.map(|p| value(s, e, p)), b.map(|p| value(s, e, p)));
                let low = va.iter().min().max(vb.iter().min()).unwrap();
                let high = va.iter().max().min(vb.iter().max()).unwrap();
                if low > high {
                    return Relation::Apart;
                }
                if low < high {
                    continue;
                }
                let axis = usize::from(s[0] == e[0]);
                let on = |t: [[i64; 2]; 3], v: [i64; 3]| {
                    let on = t
                        .iter()
                        .zip(v)
                        .filter(|(_, v)| v == low)
                        .map(|(p, _)| p[axis]);
                    let on: Vec<_> = on.collect();
                    (*on.iter().min().unwrap(), *on.iter().max().unwrap())
                };
                let (x, y) = (on(a, va), on(b, vb));
                return match x.0.max(y.0).cmp(&x.1.min(y.1)) {
                    Ordering::Less => FLAT_LINE,
                    Ordering::Equal => FLAT_POINT,
                    Ordering::Greater => Relation::Apart,
                };
            }
        }
        Relation::Overlap
    }

    /// Corners on a small grid, so that touching, sharing corners and lying flat happen all the
    /// time.
    #[test]
    fn it_agrees_with_fractions_on_a_million_pairs() {
        let mut state = 11u64;
        let mut number = |limit: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % limit) as i64
        };
        let mut seen: HashMap<Relation, usize> = HashMap::new();
        for round in 0..1_000_000 {
            let limit = [2, 3, 4, 7, 40][round % 5];
            let depth = [1, 2, limit][round % 3];
            let mut triangle = || [(); 3].map(|()| [number(limit), number(limit), number(depth)]);
            let (a, b) = (triangle(), triangle());
            let expected = by_fractions(a, b);
            // Moved and shrunk by numbers that are exact, it stays the same.
            let real = |t: [Whole; 3]| t.map(|p| p.map(|v| (v as f64 - 1.0) / 1024.0));
            let (a, b) = (real(a), real(b));
            assert_eq!(relation(&a, &b), expected, "{a:?} {b:?}");
            assert_eq!(relation(&b, &a), expected, "{b:?} {a:?}");
            let turned = [a[2], a[1], a[0]];
            assert_eq!(relation(&turned, &b), expected, "{turned:?} {b:?}");
            *seen.entry(expected).or_default() += 1;
        }
        assert_eq!(seen.len(), 7);
        assert!(seen.values().all(|count| *count > 5000), "{seen:?}");
    }

    #[test]
    fn the_smallest_difference_counts() {
        let floor = [[0.0, 0.0, 0.0], [9.0, 0.0, 0.0], [0.0, 9.0, 0.0]];
        let above = |z: f64| [[1.0, 1.0, z], [2.0, 1.0, 5.0], [1.0, 2.0, 5.0]];
        assert_eq!(relation(&floor, &above(f64::MIN_POSITIVE)), Relation::Apart);
        assert_eq!(relation(&floor, &above(0.0)), POINT);
        assert_eq!(
            relation(&floor, &above(-f64::MIN_POSITIVE)),
            Relation::Crossing
        );
        // 0.1 + 0.2 isn't 0.3.
        let wall = |x: f64| [[x, 0.0, 0.0], [x, 5.0, 0.0], [x, 0.0, 5.0]];
        assert_eq!(relation(&wall(0.3), &wall(0.3)), Relation::Overlap);
        assert_eq!(relation(&wall(0.3), &wall(0.1 + 0.2)), Relation::Apart);
        // Without area there's no surface.
        let line = [[1.0, 1.0, -1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 3.0]];
        assert_eq!(relation(&floor, &line), Relation::Apart);
        assert_eq!(relation(&line, &floor), Relation::Apart);
    }
}
