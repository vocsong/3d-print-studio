//! What a plate's report says about shapes that are easy to work out by hand.

use std::{convert::Infallible, f64::consts::FRAC_PI_2};
use studio_inspect::{PairReport, PartReport, Report, Settings, inspect};
use studio_manifold::Solid;
use studio_mesh::{Bounds, Combine, Mesh, Transform};

type Point = [f64; 3];
type Rows = [[f64; 4]; 3];

fn look(parts: &[(&Mesh, Transform)]) -> Report {
    let Ok(report) = inspect(parts, &Settings::default(), &|| Ok::<_, Infallible>(()));
    report
}

fn look_at(mesh: &Mesh) -> PartReport {
    look(&[(mesh, Transform::IDENTITY)]).parts.remove(0)
}

fn moved(mesh: &Mesh, by: Point) -> Mesh {
    mesh.placed(&at(by)).unwrap()
}

fn block(low: Point, size: Point) -> Mesh {
    let cube = Mesh::from_solid(&Solid::cuboid(size).unwrap()).unwrap();
    moved(&cube, low)
}

fn at([x, y, z]: Point) -> Transform {
    let rows = [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]];
    Transform::new(rows).unwrap()
}

/// Turned around an axis by quarter turns, as exactly as sines and cosines get.
fn turned(axis: usize, quarters: i32) -> Transform {
    let (sin, cos) = (f64::from(quarters) * FRAC_PI_2).sin_cos();
    let (one, other) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut rows: Rows = [[0.0; 4]; 3];
    rows[axis][axis] = 1.0;
    rows[one][one] = cos;
    rows[one][other] = -sin;
    rows[other][one] = sin;
    rows[other][other] = cos;
    Transform::new(rows).unwrap()
}

/// All of them in one mesh, as separate pieces.
fn together(meshes: &[Mesh]) -> Mesh {
    let (mut corners, mut triangles) = (Vec::new(), Vec::new());
    for mesh in meshes {
        let base = corners.len() as u32;
        corners.extend(mesh.vertices().iter().map(|vertex| vertex.map(f64::from)));
        let own = mesh.triangles().iter();
        triangles.extend(own.map(|triangle| triangle.map(|corner| corner + base)));
    }
    Mesh::new(&corners, &triangles).unwrap()
}

fn join(meshes: &[Mesh]) -> Mesh {
    Mesh::combine(Combine::Join, meshes).unwrap()
}

/// A cap of 60 × 20 × 5 mm on a foot of 10 × 20 × 20 mm.
fn tee() -> Mesh {
    let foot = block([25.0, 0.0, 0.0], [10.0, 20.0, 20.5]);
    join(&[foot, block([0.0, 0.0, 20.0], [60.0, 20.0, 5.0])])
}

fn assert_box(found: Option<Bounds>, min: Point, max: Point) {
    let found = found.expect("they overlap");
    for (a, b) in [(found.min, min), (found.max, max)] {
        let close = (0..3).all(|axis| (a[axis] - b[axis]).abs() < 1e-4);
        assert!(close, "{found:?} isn't {min:?} to {max:?}");
    }
}

/// How two parts are in each other's way, whichever comes first.
fn pair(one: (&Mesh, Transform), other: (&Mesh, Transform)) -> Option<PairReport> {
    let [mut report, back] = [look(&[one, other]), look(&[other, one])];
    let overlaps = [&report, &back].map(|report| report.pairs.first().map(|pair| pair.overlap));
    assert_eq!(overlaps[0], overlaps[1]);
    report.pairs.pop()
}

#[test]
fn parts_in_each_other_overlap_even_if_no_surface_goes_through_another() {
    let cube = block([0.0; 3], [20.0; 3]);
    let first = (&cube, at([10.0, 10.0, 0.0]));
    // Half of each is in the other, and all their sides line up.
    let half = pair(first, (&cube, at([20.0, 10.0, 0.0]))).unwrap();
    assert!(half.trouble.crossing.is_empty());
    assert_box(half.overlap, [20.0, 10.0, 0.0], [30.0, 30.0, 20.0]);
    // The same thing twice.
    let twice = pair(first, first).unwrap();
    assert_box(twice.overlap, [10.0, 10.0, 0.0], [30.0, 30.0, 20.0]);
    // One in the middle of another one, so they don't even touch.
    let large = block([0.0; 3], [40.0; 3]);
    let inside = pair((&large, at([0.0; 3])), (&cube, at([10.0; 3]))).unwrap();
    assert!(inside.trouble.is_empty());
    assert_box(inside.overlap, [10.0; 3], [30.0; 3]);
    // In a hollow there's nothing to be in the way of.
    let shell = Mesh::combine(Combine::Subtract, &[large, block([5.0; 3], [30.0; 3])]).unwrap();
    assert_eq!(pair((&shell, at([0.0; 3])), (&cube, at([10.0; 3]))), None);
}

#[test]
fn blocks_overlap_or_touch_as_their_sizes_say() {
    let mut state = 3u64;
    let mut number = |limit: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % limit) as f64
    };
    let mut seen = [0; 3];
    for _ in 0..600 {
        let mut any = |least: f64| [(); 3].map(|()| least + 5.0 * number(4));
        let (low, size, other_low, other_size) = (any(0.0), any(5.0), any(0.0), any(5.0));
        let min: Point = std::array::from_fn(|i| low[i].max(other_low[i]));
        let max: Point =
            std::array::from_fn(|i| (low[i] + size[i]).min(other_low[i] + other_size[i]));
        let least = (0..3)
            .map(|i| max[i] - min[i])
            .fold(f64::INFINITY, f64::min);
        let blocks = [block([0.0; 3], size), block([0.0; 3], other_size)];
        let parts = [(&blocks[0], at(low)), (&blocks[1], at(other_low))];
        let found = look(&parts).pairs.pop();
        if least < 0.0 {
            assert_eq!(found, None);
            seen[0] += 1;
        } else if least == 0.0 {
            let found = found.unwrap();
            assert!(found.overlap.is_none() && !found.trouble.is_empty());
            seen[1] += 1;
        } else {
            assert_box(found.unwrap().overlap, min, max);
            seen[2] += 1;
        }
    }
    assert!(seen.iter().all(|count| *count > 40), "{seen:?}");
}

#[test]
fn rounding_doesnt_decide_whether_neighbours_touch() {
    for tenths in 1..400 {
        let width = f64::from(tenths) / 10.0;
        let blocks = [width, 7.3].map(|width| block([0.0; 3], [width, 9.1, 5.7]));
        let start = 12.3;
        let parts = [
            (&blocks[0], at([start, 0.0, 0.0])),
            (&blocks[1], at([start + width, 0.0, 0.0])),
        ];
        let found = look(&parts).pairs.pop();
        let found = found.unwrap_or_else(|| panic!("{width} mm isn't noticed"));
        assert!(found.overlap.is_none(), "{width} mm: {found:?}");
        assert!(found.trouble.crossing.is_empty() && !found.trouble.is_empty());
    }
    // What's really in the way still is, and what's really apart too.
    let cube = block([0.0; 3], [20.0; 3]);
    let beside = |x: f64| pair((&cube, at([0.0; 3])), (&cube, at([x, 0.0, 0.0])));
    assert_box(beside(19.8).unwrap().overlap, [19.8, 0.0, 0.0], [20.0; 3]);
    assert_eq!(beside(20.1), None);
}

fn cylinder(across: f64, height: f64, sides: i32) -> Mesh {
    Mesh::from_solid(&Solid::cylinder(height, across / 2.0, sides).unwrap()).unwrap()
}

/// Turned around Z, by any angle.
fn swung(degrees: f64) -> Transform {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let rows = [
        [cos, -sin, 0.0, 0.0],
        [sin, cos, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    Transform::new(rows).unwrap()
}

#[test]
fn a_pin_that_fits_its_hole_only_touches_it() {
    let body = block([-25.0, -25.0, 0.0], [50.0, 50.0, 10.0]);
    for across in [3.0, 10.0, 30.0, 40.0] {
        let tool = moved(&cylinder(across, 12.0, 44), [0.0, 0.0, -1.0]);
        let body = Mesh::combine(Combine::Subtract, &[body.clone(), tool]).unwrap();
        let pin = cylinder(across, 10.0, 44);
        // The flat sides line up, nearly line up, or the edges of one are in the middle of the
        // other's sides.
        for degrees in [0.0, 1e-4, 0.01, 0.3, 90.0 / 44.0, 4.1] {
            let found = pair((&body, Transform::IDENTITY), (&pin, swung(degrees))).unwrap();
            assert_eq!(found.overlap, None, "{across} mm, {degrees}°");
        }
        let thick = cylinder(across + 0.5, 10.0, 44);
        let found = pair((&body, Transform::IDENTITY), (&thick, swung(4.1))).unwrap();
        assert!(found.overlap.is_some(), "{across}");
    }
}

#[test]
fn an_inlay_only_touches_what_its_cut_out_of() {
    let mut numbers = Numbers(41);
    for round in 0..150 {
        let whole = |numbers: &mut Numbers, low: f64, high: f64| numbers.between(low, high).round();
        let size = [
            whole(&mut numbers, 20.0, 60.0),
            whole(&mut numbers, 20.0, 60.0),
            6.0,
        ];
        let plate = block([0.0; 3], size);
        // It goes right through, or stops halfway.
        let deep = if round % 2 == 0 { 0.0 } else { 3.0 };
        let mut tiles = Vec::new();
        for _ in 0..2 {
            let [x, y] = [0, 1].map(|axis| whole(&mut numbers, 2.0, size[axis] - 12.0));
            let (wide, tall) = (whole(&mut numbers, 3.0, 10.0), 9.0 - deep);
            let tile = if numbers.below(2) == 0 {
                block([x, y, deep], [wide, whole(&mut numbers, 3.0, 10.0), tall])
            } else {
                let at = [x + wide / 2.0, y + wide / 2.0, deep];
                moved(&cylinder(wide, tall, 48), at)
            };
            tiles.push(tile);
        }
        // Now and then two of them make a sliver that's too thin to store.
        let Ok(inlay) = Mesh::combine(Combine::Join, &tiles) else {
            continue;
        };
        let Ok(rest) = Mesh::combine(Combine::Subtract, &[plate, inlay.clone()]) else {
            continue;
        };
        // Anywhere on the plate, and turned.
        let place = at([100.3, 80.7, 0.0]);
        let place = place.after(&swung(numbers.between(0.0, 90.0))).unwrap();
        for place in [Transform::IDENTITY, place] {
            let found = pair((&rest, place), (&inlay, place)).unwrap();
            assert_eq!(found.overlap, None, "round {round}");
            assert!(!found.trouble.is_empty());
        }
    }
}

#[test]
fn neighbours_that_are_turned_together_still_only_touch() {
    let mut numbers = Numbers(43);
    for _ in 0..300 {
        let size = [(); 3].map(|()| numbers.between(3.0, 30.0));
        let cube = block([0.0; 3], size);
        let turn = swung(numbers.between(0.0, 90.0));
        let turn = at([90.0, 70.0, 0.0]).after(&turn).unwrap();
        for (beside, overlaps) in [(size[0], false), (size[0] - 0.3, true)] {
            let places = [turn, turn.after(&at([beside, 0.0, 0.0])).unwrap()];
            let found = pair((&cube, places[0]), (&cube, places[1])).unwrap();
            assert_eq!(found.overlap.is_some(), overlaps, "{size:?}");
        }
    }
}

#[test]
fn a_surface_that_isnt_closed_can_be_in_the_way_too() {
    let cube = block([0.0; 3], [20.0; 3]);
    let sheet = [[-5.0, 5.0, 5.0], [30.0, 5.0, 5.0], [-5.0, 15.0, 5.0]];
    let sheet = Mesh::new(&sheet, &[[0, 1, 2]]).unwrap();
    let found = pair((&cube, at([0.0; 3])), (&sheet, at([0.0; 3]))).unwrap();
    let overlap = found.overlap.unwrap();
    assert!(
        (overlap.min[2], overlap.max[2]) == (5.0, 5.0),
        "{overlap:?}"
    );
    let on_top = pair((&cube, at([0.0; 3])), (&sheet, at([0.0, 0.0, 15.0]))).unwrap();
    assert_eq!(on_top.overlap, None);
}

/// How high and how large what hangs is, from the bottom up. If something is below some of a face,
/// the rest is an estimate.
#[track_caller]
fn assert_hangs(part: &PartReport, expected: &[(f64, f64)]) {
    let found = part.overhangs.iter().map(|o| (o.height, o.area, o.whole));
    let mut found: Vec<_> = found.collect();
    found.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let same = found.len() == expected.len()
        && found.iter().zip(expected).all(|(found, expected)| {
            let off = expected.1 * if found.2 { 1e-5 } else { 0.03 };
            (found.0 - expected.0).abs() < 1e-3 && (found.1 - expected.1).abs() < off
        });
    assert!(same, "{found:?} isn't {expected:?}");
}

#[test]
fn turning_a_part_doesnt_hide_what_hangs() {
    let tee = tee();
    assert_hangs(&look_at(&tee), &[(20.0, 500.0); 2]);
    // Saved upside down or on its side, and turned back in steps that round.
    for axis in 0..2 {
        for quarters in 1..4 {
            let saved = tee.placed(&turned(axis, -quarters)).unwrap();
            let mut place = Transform::IDENTITY;
            for _ in 0..quarters {
                place = turned(axis, 1).after(&place).unwrap();
            }
            let place = at([100.0, 100.0, 0.0]).after(&place).unwrap();
            let report = look(&[(&saved, place)]).parts.remove(0);
            assert_hangs(&report, &[(20.0, 500.0); 2]);
        }
    }
    // Upside down nothing hangs.
    let rows = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, -1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0, 25.0],
    ];
    let over = look(&[(&tee, Transform::new(rows).unwrap())])
        .parts
        .remove(0);
    assert_hangs(&over, &[]);
}

#[test]
fn a_face_hangs_as_far_as_nothing_is_below_it() {
    // Two crumbs, right where the middles of its two triangles are.
    let plate = moved(&tee(), [0.0; 3]);
    let crumbs = [[8.0, 6.0, 0.0], [16.0, 13.0, 0.0]].map(|low| block(low, [1.0; 3]));
    let found = look(&[
        (&plate, Transform::IDENTITY),
        (&crumbs[0], Transform::IDENTITY),
        (&crumbs[1], Transform::IDENTITY),
    ]);
    assert_hangs(&found.parts[0], &[(20.0, 498.0), (20.0, 500.0)]);
    // A quarter of it is over a block, half a millimetre lower or right below.
    for tall in [19.5, 20.0] {
        let under = block([0.0; 3], [12.5, 10.0, tall]);
        let parts = [(&plate, Transform::IDENTITY), (&under, Transform::IDENTITY)];
        assert_hangs(&look(&parts).parts[0], &[(20.0, 375.0), (20.0, 500.0)]);
    }
    let table = block([-1.0, -1.0, 0.0], [62.0, 22.0, 3.0]);
    let parts = [(&plate, Transform::IDENTITY), (&table, Transform::IDENTITY)];
    assert_hangs(&look(&parts).parts[0], &[]);
}

#[test]
fn a_disc_of_thin_slices_is_one_face() {
    let disc = moved(&cylinder(40.0, 3.0, 4000), [50.0, 50.0, 7.0]);
    let foot = block([49.0, 49.0, 0.0], [2.0, 2.0, 8.0]);
    // The area of a shape with 4000 sides, without the foot.
    let area = 2000.0 * 400.0 * (std::f64::consts::TAU / 4000.0).sin() - 4.0;
    assert_hangs(&look_at(&join(&[disc, foot])), &[(7.0, area)]);
}

#[test]
fn a_loose_piece_doesnt_hide_what_hangs_on_another() {
    // A frame that's higher than the bed, all around the top of the T.
    let frame = [
        block([-10.0, -10.0, 18.0], [80.0, 40.0, 10.0]),
        block([-5.0, -5.0, 17.0], [70.0, 30.0, 12.0]),
    ];
    let frame = Mesh::combine(Combine::Subtract, &frame).unwrap();
    let report = look_at(&together(&[tee(), frame]));
    let raised: Vec<_> = report.pieces.iter().map(|p| (p.raised, p.held)).collect();
    let tee = raised
        .iter()
        .position(|piece| *piece == (false, false))
        .unwrap();
    assert_eq!(raised[1 - tee], (true, false));
    let own: Vec<_> = report.overhangs.iter().filter(|o| o.piece == tee).collect();
    assert_eq!(own.len(), 2);
    assert_eq!(report.overhangs.len(), 3, "and the frame's own");
}

#[test]
fn a_triangle_without_area_changes_nothing() {
    let tee = tee();
    let corners: Vec<_> = tee.vertices().iter().map(|v| v.map(f64::from)).collect();
    // One of its triangles is split at the middle of a side, and a flat one fills the gap.
    let (first, rest) = tee.triangles().split_first().unwrap();
    let [a, b, c] = *first;
    let middle =
        [0, 1, 2].map(|axis| (corners[a as usize][axis] + corners[b as usize][axis]) / 2.0);
    let new = corners.len() as u32;
    let mut triangles = vec![[a, new, c], [new, b, c], [a, b, new]];
    triangles.extend(rest);
    let odd = Mesh::new(&[corners, vec![middle]].concat(), &triangles).unwrap();
    assert_eq!(odd.report().degenerate, 1);
    let report = look_at(&odd);
    assert!(report.sections.is_some());
    assert_hangs(&report, &[(20.0, 500.0); 2]);
}

#[test]
fn without_an_inside_nothing_is_said_about_it() {
    let tee = tee();
    let corners: Vec<_> = tee.vertices().iter().map(|v| v.map(f64::from)).collect();
    let inside_out: Vec<_> = tee.triangles().iter().map(|&[a, b, c]| [c, b, a]).collect();
    let open = &tee.triangles()[1..];
    for triangles in [&inside_out[..], open] {
        let report = look_at(&Mesh::new(&corners, triangles).unwrap());
        assert!(report.sections.is_none() && report.overhangs.is_empty());
    }
}

/// A bar from one place on the bed to another place higher up, 5 mm wide.
fn leaning(from: f64, to: f64, bottom: f64, top: f64) -> Mesh {
    let ring = |x: f64, z: f64| {
        [
            [x, 0.0, z],
            [x + 5.0, 0.0, z],
            [x + 5.0, 5.0, z],
            [x, 5.0, z],
        ]
    };
    let corners = [ring(from, bottom), ring(to, top)].concat();
    let mut triangles = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
    for side in 0..4 {
        let next = (side + 1) % 4;
        triangles.extend([[side, next, next + 4], [side, next + 4, side + 4]]);
    }
    Mesh::new(&corners, &triangles).unwrap()
}

#[test]
fn what_only_leans_doesnt_start_in_the_air() {
    // A V whose arms are joined at the foot. No cut shows them above where the last one did.
    let foot = block([0.0, 0.0, 0.0], [5.0, 5.0, 2.0]);
    let arms = [-44.0, 44.0].map(|top| leaning(0.0, top, 1.0, 120.0));
    let vee = join(&[foot, arms[0].clone(), arms[1].clone()]);
    let sections = look_at(&vee).sections.unwrap();
    assert!(sections.floating.len() > 4, "{sections:?}");
    assert_eq!(sections.starts, []);
}

#[test]
fn what_starts_in_the_air_is_found_where_it_starts() {
    // A gallows, with a rod that hangs down from it.
    let parts = [
        block([0.0; 3], [5.0, 5.0, 80.0]),
        block([0.0, 0.0, 75.0], [40.0, 5.0, 5.0]),
        block([30.0, 0.0, 33.5], [4.0, 4.0, 42.0]),
    ];
    let sections = look_at(&join(&parts)).sections.unwrap();
    let [start] = &sections.starts[..] else {
        panic!("{sections:?}");
    };
    assert!((start.lowest[2] - 33.5).abs() < 1e-4, "{start:?}");
    assert_eq!(start.piece, Some(0));
    assert_box(Some(start.bounds), [30.0, 0.0, 33.5], [34.0, 4.0, 40.0]);
}

/// Whether each piece is raised and something holds it up, in the order of the parts.
fn standing(parts: &[(&Mesh, Transform)]) -> Vec<(bool, bool)> {
    let report = look(parts);
    let pieces = report.parts.iter().flat_map(|part| &part.pieces);
    pieces.map(|piece| (piece.raised, piece.held)).collect()
}

const BED: (bool, bool) = (false, false);
const HELD: (bool, bool) = (true, true);
const LOOSE: (bool, bool) = (true, false);

/// The same whether they're several parts or pieces of one.
#[track_caller]
fn assert_standing(parts: &[Mesh], expected: &[(bool, bool)]) {
    let apart: Vec<_> = parts
        .iter()
        .map(|part| (part, Transform::IDENTITY))
        .collect();
    assert_eq!(standing(&apart), expected);
    let one = together(parts);
    let mut found = standing(&[(&one, Transform::IDENTITY)]);
    let mut expected = expected.to_vec();
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found, expected, "in one mesh");
}

fn ball(across: f64, at: Point) -> Mesh {
    let ball = Solid::sphere(across / 2.0, 32).unwrap();
    moved(&Mesh::from_solid(&ball).unwrap(), at)
}

#[test]
fn what_stands_on_something_isnt_in_the_air() {
    let plate = block([0.0; 3], [50.0, 50.0, 5.0]);
    let cube = |at: Point| block(at, [10.0; 3]);
    for (other, expected) in [
        // On it, a little apart from it, in it, and over its edge.
        (cube([20.0, 20.0, 5.0]), HELD),
        (cube([20.0, 20.0, 5.005]), HELD),
        (cube([20.0, 20.0, 4.995]), HELD),
        (cube([20.0, 20.0, 3.0]), HELD),
        (cube([45.0, 20.0, 5.0]), HELD),
        (cube([45.0, 20.0, 3.0]), HELD),
        (ball(10.0, [20.0, 20.0, 10.0]), HELD),
        (ball(10.0, [20.0, 20.0, 8.0]), HELD),
        // Over it, and beside it.
        (cube([20.0, 20.0, 6.0]), LOOSE),
        (cube([50.0, 20.0, 3.0]), LOOSE),
        (cube([60.0, 20.0, 3.0]), LOOSE),
        (ball(10.0, [55.0, 20.0, 7.0]), LOOSE),
    ] {
        assert_standing(&[plate.clone(), other], &[BED, expected]);
    }
    // Two that start at the same height can't hold each other up.
    assert_standing(&[cube([0.0, 0.0, 5.0]), cube([5.0, 3.0, 5.0])], &[LOOSE; 2]);
    // The inside of a hollow isn't a loose piece.
    let hollow = [block([0.0; 3], [20.0; 3]), block([5.0; 3], [10.0; 3])];
    let hollow = Mesh::combine(Combine::Subtract, &hollow).unwrap();
    let mut found = standing(&[(&hollow, Transform::IDENTITY)]);
    found.sort_unstable();
    assert_eq!(found, [BED, HELD]);
}

#[test]
fn a_table_is_held_by_its_legs_and_the_rest_of_it_hangs() {
    let leg = |[x, y]: [f64; 2], tall: f64| block([x, y, 0.0], [2.0, 2.0, tall]);
    let legs = [[5.0, 5.0], [40.0, 5.0], [5.0, 40.0], [40.0, 40.0]];
    let top = block([0.0, 0.0, 30.0], [50.0, 50.0, 5.0]);
    // They end right below it, or go into it.
    for tall in [30.0, 31.0, 34.0] {
        let mut parts = vec![top.clone()];
        parts.extend(legs.map(|place| leg(place, tall)));
        assert_standing(&parts, &[HELD, BED, BED, BED, BED]);
    }
    // One post in the middle that goes in a little.
    let post = block([20.0, 20.0, 0.0], [10.0, 10.0, 31.0]);
    let parts = [(&top, Transform::IDENTITY), (&post, Transform::IDENTITY)];
    let report = look(&parts);
    assert!(report.parts[0].pieces[0].held);
    assert_hangs(&report.parts[0], &[(30.0, 2400.0)]);
}

/// Letters on a sign meet hundreds of its triangles, long before the last one's turn.
#[test]
fn many_pieces_on_one_plate_are_all_held() {
    let mut sign = vec![block([0.0; 3], [200.0, 30.0, 3.1])];
    for x in 0..14 {
        for y in 0..4 {
            let at = [5.0 + 13.0 * f64::from(x), 3.0 + 6.0 * f64::from(y), 0.0];
            let stud = cylinder(5.0, 4.0, 48);
            sign.push(moved(&stud, [at[0], at[1], 3.1]));
        }
    }
    let base = sign.remove(0);
    let letters = together(&sign);
    let report = look(&[
        (&base, Transform::IDENTITY),
        (&letters, Transform::IDENTITY),
    ]);
    assert_eq!(report.pairs.len(), 1);
    assert!(report.pairs[0].overlap.is_none());
    let pieces = &report.parts[1].pieces;
    assert_eq!(pieces.len(), 56);
    assert!(pieces.iter().all(|piece| piece.held), "{pieces:?}");
}

#[test]
fn something_around_or_beside_it_doesnt_hold_a_piece_up() {
    let cube = |at: Point, size: f64| block(at, [size; 3]);
    // In a hollow, high above its floor, and on its floor.
    let shell = [cube([0.0; 3], 40.0), cube([5.0; 3], 30.0)];
    let shell = Mesh::combine(Combine::Subtract, &shell).unwrap();
    for (up, expected) in [(15.0, LOOSE), (5.0, HELD)] {
        let inner = cube([15.0, 15.0, up], 10.0);
        let one = together(&[shell.clone(), inner.clone()]);
        let mut found = standing(&[(&one, Transform::IDENTITY)]);
        found.sort_unstable();
        let mut all = [BED, HELD, expected];
        all.sort_unstable();
        assert_eq!(found, all, "{up} in one mesh");
        let apart = [(&shell, Transform::IDENTITY), (&inner, Transform::IDENTITY)];
        assert_eq!(standing(&apart).last(), Some(&expected), "{up}");
    }
    // Above one that isn't closed on top, wherever the triangle is missing or turned.
    let below = cube([0.0; 3], 20.0);
    let corners: Vec<_> = below.vertices().iter().map(|v| v.map(f64::from)).collect();
    for triangle in 0..12 {
        let mut missing = below.triangles().to_vec();
        missing.remove(triangle);
        let mut turned = below.triangles().to_vec();
        turned[triangle].reverse();
        for triangles in [missing, turned] {
            let below = Mesh::new(&corners, &triangles).unwrap();
            assert_standing(&[below, cube([4.0, 4.0, 40.0], 12.0)], &[BED, LOOSE]);
        }
    }
    // A round arm that's stuck in a body at one end. Nothing is under the rest of it.
    let body = block([0.0; 3], [20.0, 20.0, 60.0]);
    let arm = cylinder(8.0, 40.0, 24).placed(&turned(1, 1)).unwrap();
    assert_standing(&[body, moved(&arm, [17.0, 10.0, 45.0])], &[BED, LOOSE]);
    // A round rod on two blocks is held at both ends.
    let blocks = [0.0, 30.0].map(|x| block([x, 0.0, 0.0], [10.0, 20.0, 15.0]));
    let rod = moved(&arm, [0.0, 10.0, 19.0]);
    let [one, other] = blocks;
    assert_standing(&[one, other, rod], &[BED, BED, HELD]);
}

/// Blocks at random on a grid of 5 mm. Whether one is held up is easy to tell from the numbers.
#[test]
fn blocks_are_held_when_the_numbers_say_so() {
    let mut numbers = Numbers(47);
    let mut seen = [0; 2];
    for round in 0..250 {
        let blocks: Vec<(Point, Point)> = (0..5)
            .map(|_| {
                let low = [(); 3].map(|()| 5.0 * numbers.below(7) as f64);
                (low, [(); 3].map(|()| 5.0 + 5.0 * numbers.below(4) as f64))
            })
            .collect();
        let holds = |(low, size): &(Point, Point), (above, wide): &(Point, Point)| {
            let over = |axis: usize| {
                low[axis] < above[axis] + wide[axis] && above[axis] < low[axis] + size[axis]
            };
            over(0) && over(1) && low[2] < above[2] && low[2] + size[2] >= above[2]
        };
        let expected: Vec<_> = blocks
            .iter()
            .map(|block| {
                let raised = block.0[2] > 0.0;
                (
                    raised,
                    raised && blocks.iter().any(|other| holds(other, block)),
                )
            })
            .collect();
        let meshes: Vec<_> = blocks
            .iter()
            .map(|(low, size)| block(*low, *size))
            .collect();
        let parts: Vec<_> = meshes.iter().map(|m| (m, Transform::IDENTITY)).collect();
        assert_eq!(standing(&parts), expected, "round {round}: {blocks:?}");
        for (_, held) in expected.iter().filter(|(raised, _)| *raised) {
            seen[usize::from(*held)] += 1;
        }
    }
    assert!(seen.iter().all(|count| *count > 200), "{seen:?}");
}

#[test]
fn a_loose_piece_says_how_far_down_the_next_thing_is() {
    let cube = |at: Point| block(at, [10.0; 3]);
    let below = |parts: &[(&Mesh, Transform)]| {
        let report = look(parts);
        let below = report.parts.last().unwrap().pieces[0].below;
        below.map(|height| (height * 1e4).round() / 1e4)
    };
    let (low, high) = (cube([0.0; 3]), cube([5.0, 5.0, 11.0]));
    let apart = [(&low, Transform::IDENTITY), (&high, Transform::IDENTITY)];
    assert_eq!(below(&apart), Some(10.0));
    let away = [(&low, at([50.0, 0.0, 0.0])), (&high, Transform::IDENTITY)];
    assert_eq!(below(&away), None);
    let round = ball(10.0, [5.0, 5.0, 30.0]);
    let apart = [(&low, Transform::IDENTITY), (&round, Transform::IDENTITY)];
    assert_eq!(below(&apart), Some(10.0));
}

/// Whatever height it's at, also exactly that of a cut.
#[test]
fn what_hangs_down_is_found_at_every_height() {
    for tall in [50.0, 100.0] {
        let post = block([0.0; 3], [5.0, 5.0, tall]);
        let beam = block([0.0, 0.0, tall - 6.0], [40.0, 5.0, 6.0]);
        let base = block([0.0; 3], [50.0, 10.0, 2.0]);
        let mut down = 6.0;
        while down < tall - 8.0 {
            let rod = block([30.0, 0.5, down], [4.0, 4.0, tall - 3.0 - down]);
            let whole = [base.clone(), post.clone(), beam.clone(), rod];
            let whole = join(&whole);
            let settings = Settings {
                cuts: 24,
                ..Settings::default()
            };
            let parts = [(&whole, Transform::IDENTITY)];
            let Ok(report) = inspect(&parts, &settings, &|| Ok::<_, Infallible>(()));
            let sections = report.parts[0].sections.as_ref().unwrap();
            let [start] = &sections.starts[..] else {
                panic!("{down} of {tall}: {:?}", sections.starts);
            };
            assert!((start.lowest[2] - down).abs() < 1e-3, "{down}: {start:?}");
            down += 1.0;
        }
    }
}

#[test]
fn a_face_that_nearly_is_level_hangs_too() {
    let tee = tee();
    let tilted = |degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let rows = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, cos, -sin, 0.0],
            [0.0, sin, cos, 0.0],
        ];
        Transform::new(rows).unwrap()
    };
    // Saved at an odd angle, and turned back by hand.
    let saved = tee.placed(&tilted(35.2644)).unwrap();
    let report = look(&[(&saved, tilted(-35.26))]).parts.remove(0);
    let mut heights: Vec<_> = report.overhangs.iter().map(|o| o.height.round()).collect();
    heights.sort_by(f64::total_cmp);
    assert_eq!(heights, [20.0, 20.0], "{report:?}");
    // One that clearly slopes isn't level.
    let report = look(&[(&tee, tilted(2.0))]).parts.remove(0);
    assert_eq!(report.overhangs, []);
}

/// Numbers that look random, but are the same every time.
struct Numbers(u64);

impl Numbers {
    /// From 0 up to 1.
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as f64 / f64::from(1u32 << 31)
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next()
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() * limit as f64) as usize
    }

    /// Any way up, and moved a little.
    fn place(&mut self, far: f64) -> Transform {
        let mut place = Transform::IDENTITY;
        for axis in 0..3 {
            let (sin, cos) = self.between(0.0, std::f64::consts::TAU).sin_cos();
            let (one, other) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut rows: Rows = [[0.0; 4]; 3];
            rows[axis][axis] = 1.0;
            (rows[one][one], rows[one][other]) = (cos, -sin);
            (rows[other][one], rows[other][other]) = (sin, cos);
            place = Transform::new(rows).unwrap().after(&place).unwrap();
        }
        let by = [(); 3].map(|()| self.between(0.0, far));
        at(by).after(&place).unwrap()
    }

    fn shape(&mut self) -> Mesh {
        let size = [(); 3].map(|()| self.between(2.0, 20.0));
        match self.below(4) {
            0 => block([0.0; 3], size),
            1 => cylinder(size[0], size[1], 3 + self.below(40) as i32),
            2 => {
                let ball = Solid::sphere(size[0] / 2.0, 4 + self.below(24) as i32).unwrap();
                Mesh::from_solid(&ball).unwrap()
            }
            _ => tee(),
        }
    }
}

#[test]
fn turned_shapes_overlap_when_they_have_room_in_common() {
    let mut numbers = Numbers(17);
    let mut seen = [0; 3];
    for round in 0..500 {
        let (one, other) = (numbers.shape(), numbers.shape());
        let (here, there) = (numbers.place(4.0), numbers.place(12.0));
        let found = look(&[(&one, here), (&other, there)]).pairs.pop();
        let placed = [one.placed(&here).unwrap(), other.placed(&there).unwrap()];
        let [a, b] = placed.map(|mesh| mesh.to_solid().unwrap());
        let both = a.inside(&b).unwrap();
        let (volume, room) = (
            both.volume().unwrap(),
            found.as_ref().and_then(|f| f.overlap),
        );
        // How thick what they share is, on average.
        let (corners, triangles) = both.mesh().unwrap();
        let area: f64 = triangles
            .iter()
            .map(|triangle| area(&corners, triangle))
            .sum();
        let thick = if area > 0.0 { 2.0 * volume / area } else { 0.0 };
        if thick > 0.2 {
            assert!(room.is_some(), "round {round}: {thick} mm");
            seen[0] += 1;
        } else if volume > 0.0 {
            assert!(found.is_some(), "round {round}: {volume} mm³");
            seen[1] += 1;
        } else {
            assert!(room.is_none(), "round {round}");
            seen[2] += 1;
        }
    }
    assert!(seen[0] > 100 && seen[2] > 50, "{seen:?}");
}

fn area(corners: &[[f32; 3]], triangle: &[u32; 3]) -> f64 {
    let [a, b, c] = triangle.map(|corner| corners[corner as usize].map(f64::from));
    let [u, v] = [b, c].map(|p| [0, 1, 2].map(|axis| p[axis] - a[axis]));
    let across = [0, 1, 2].map(|axis| {
        let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
        u[i] * v[j] - u[j] * v[i]
    });
    across.iter().map(|part| part * part).sum::<f64>().sqrt() / 2.0
}

#[test]
fn damaged_shapes_never_stop_it() {
    let mut numbers = Numbers(29);
    for _ in 0..300 {
        let mut damaged = || {
            let mesh = numbers.shape();
            let mut corners: Vec<_> = mesh.vertices().iter().map(|v| v.map(f64::from)).collect();
            let mut triangles = mesh.triangles().to_vec();
            for _ in 0..numbers.below(6) {
                let (n, m) = (numbers.below(triangles.len()), numbers.below(corners.len()));
                match numbers.below(6) {
                    0 if triangles.len() > 4 => {
                        triangles.swap_remove(n);
                    }
                    1 => triangles[n].reverse(),
                    2 => triangles.push(triangles[n]),
                    3 => triangles[n][0] = m as u32,
                    4 => corners[m][numbers.below(3)] += numbers.between(-9.0, 9.0),
                    _ => triangles.push([n as u32 % 3, m as u32, m as u32]),
                }
            }
            let mut place = numbers.place(20.0);
            if numbers.below(3) == 0 {
                let mirror = [
                    [-1.5, 0.0, 0.0, 0.0],
                    [0.0, 0.3, 0.0, 0.0],
                    [0.0, 0.0, 2.0, 0.0],
                ];
                place = place.after(&Transform::new(mirror).unwrap()).unwrap();
            }
            (Mesh::new(&corners, &triangles).ok(), place)
        };
        let parts = [damaged(), damaged()];
        let parts: Vec<_> = parts
            .iter()
            .filter_map(|(m, p)| Some((m.as_ref()?, *p)))
            .collect();
        assert_eq!(look(&parts).parts.len(), parts.len());
    }
}
