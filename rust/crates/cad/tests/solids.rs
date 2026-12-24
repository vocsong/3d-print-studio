//! Expected numbers come from the Python version (CadQuery 2.8.0, OCCT 7.9.3) or from
//! geometry worked out by hand, never from this crate.

use glam::DVec3;
use std::{collections::HashMap, f64::consts::PI};
use studio_cad::{CadError, FaceKind, MAX_FILE_BYTES, Side, SideForm, Solid, goes_around};

/// Radius 20 mm, height 35 mm, based at (4, -3, 8).
const CYLINDER: &[u8] = include_bytes!("../../../../tests/fixtures/solid-bounds-cylinder.step");

fn cylinder() -> Solid {
    let mut solids = Solid::from_step(CYLINDER).unwrap();
    assert_eq!(solids.len(), 1);
    solids.remove(0)
}

#[track_caller]
fn close(got: f64, want: f64, tolerance: f64) {
    assert!((got - want).abs() <= tolerance, "got {got}, want {want}");
}

#[track_caller]
fn has_bounds(solid: &Solid, min: [f64; 3], max: [f64; 3]) {
    let bounds = solid.bounds().unwrap();
    for axis in 0..3 {
        close(bounds.min[axis], min[axis], 1e-9);
        close(bounds.max[axis], max[axis], 1e-9);
    }
}

fn refusal(bytes: &[u8]) -> Option<CadError> {
    Solid::from_brep(bytes).err()
}

#[test]
fn reads_step_with_exact_measurements() {
    let solid = cylinder();
    close(solid.volume(), PI * 400.0 * 35.0, 1e-6);
    has_bounds(&solid, [-16.0, -23.0, 8.0], [24.0, 17.0, 43.0]);

    let mut faces = solid.faces();
    faces.sort_by_key(|face| face.kind);
    let kinds: Vec<_> = faces.iter().map(|face| face.kind).collect();
    assert_eq!(
        kinds,
        [FaceKind::Plane, FaceKind::Plane, FaceKind::Cylinder]
    );
    close(faces[0].area, 400.0 * PI, 1e-8);
    close(faces[1].area, 400.0 * PI, 1e-8);
    close(faces[2].area, 2.0 * PI * 20.0 * 35.0, 1e-6);
}

#[test]
fn bounds_of_a_tilted_cylinder_match_python() {
    let tilted = cylinder().rotated([1.0, 0.0, 0.0], PI / 6.0).unwrap();
    has_bounds(
        &tilted,
        [-16.0, -41.41858428704209, -4.571796769724489],
        [24.0, 10.722431864335459, 45.739092362730865],
    );
}

#[test]
fn step_and_brep_round_trips_keep_the_solid() {
    let solid = cylinder();
    let step = Solid::from_step(&solid.to_step().unwrap()).unwrap();
    let brep = Solid::from_brep(&solid.to_brep().unwrap()).unwrap();
    for copies in [step, brep] {
        assert_eq!(copies.len(), 1);
        close(copies[0].volume(), solid.volume(), 1e-6);
        has_bounds(&copies[0], [-16.0, -23.0, 8.0], [24.0, 17.0, 43.0]);
    }
}

#[test]
fn edge_treatments_and_cuts_match_python() {
    let block = Solid::cuboid([40.0, 30.0, 16.0]).unwrap();
    close(
        block.fillet_upright_edges(2.0).unwrap().volume(),
        19145.061929829746,
        1e-6,
    );
    close(
        block.chamfer_upright_edges(2.0).unwrap().volume(),
        19072.0,
        1e-6,
    );

    let drill = Solid::cylinder([20.0, 15.0, -1.0], [0.0, 0.0, 18.0], 2.0).unwrap();
    close(
        block.cut(&drill).unwrap().volume(),
        19200.0 - PI * 4.0 * 16.0,
        1e-6,
    );
}

fn block(corner: [f64; 3], size: [f64; 3]) -> Solid {
    let block = Solid::cuboid(size).unwrap();
    let [x, y, z] = corner;
    block
        .placed(&[[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]])
        .unwrap()
}

#[test]
fn solids_are_joined_and_subtracted() {
    // Two that overlap, and one on its own.
    let all = [
        block([0.0; 3], [10.0; 3]),
        block([5.0, 0.0, 0.0], [10.0; 3]),
        block([30.0, 0.0, 0.0], [2.0; 3]),
    ];
    let mut joined = Solid::join(&all).unwrap();
    joined.sort_by(|a, b| b.volume().total_cmp(&a.volume()));
    assert_eq!(joined.len(), 2);
    close(joined[0].volume(), 1500.0, 1e-9);
    has_bounds(&joined[0], [0.0; 3], [15.0, 10.0, 10.0]);
    close(joined[1].volume(), 8.0, 1e-9);
    assert_eq!(Solid::join(&all[..1]).unwrap().len(), 1);

    // A slot right through leaves two pieces, whatever else is taken away.
    let slot = block([4.0, -1.0, -1.0], [2.0, 12.0, 12.0]);
    let corner = block([0.0; 3], [1.0; 3]);
    let mut left = Solid::subtract(&[all[0].clone(), slot, corner]).unwrap();
    left.sort_by(|a, b| b.volume().total_cmp(&a.volume()));
    assert_eq!(left.len(), 2);
    close(left[0].volume(), 400.0, 1e-9);
    close(left[1].volume(), 399.0, 1e-9);
    let everything = block([-1.0; 3], [12.0; 3]);
    let nothing = Solid::subtract(&[all[0].clone(), everything]).unwrap();
    assert!(nothing.is_empty());

    let ball = Solid::sphere(10.0).unwrap();
    close(ball.volume(), 4000.0 / 3.0 * PI, 1e-6);
    has_bounds(&ball, [-10.0; 3], [10.0; 3]);
}

#[test]
fn a_solid_goes_where_its_matrix_says() {
    // An L, so turning and mirroring it can't look the same.
    let whole = [
        block([0.0; 3], [8.0, 2.0, 1.0]),
        block([0.0; 3], [2.0, 5.0, 3.0]),
    ];
    let shape = Solid::join(&whole).unwrap().remove(0);
    let volume = shape.volume();
    // A turn around a slanted axis, by the usual formula.
    let (axis, angle) = ([2.0 / 3.0, -1.0 / 3.0, 2.0 / 3.0], 2.1f64);
    let (sine, cosine) = angle.sin_cos();
    let turn: [[f64; 3]; 3] = std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let [i, j] = [axis[row], axis[column]];
            let across = match (column + 3 - row) % 3 {
                0 => cosine,
                1 => -axis[(row + 2) % 3] * sine,
                _ => axis[(row + 1) % 3] * sine,
            };
            i * j * (1.0 - cosine) + across
        })
    });
    for (scale, mirror) in [(1.0, 1.0), (2.5, 1.0), (1.0, -1.0), (0.4, -1.0)] {
        let rows: [[f64; 4]; 3] = std::array::from_fn(|row| {
            let [x, y, z] = turn[row];
            let away = [100.0, -40.0, 7.5][row];
            [x * scale, y * scale, z * scale * mirror, away]
        });
        let placed = shape.placed(&rows).unwrap();
        close(placed.volume(), volume * scale.powi(3), 1e-6);
        // Each corner of the solid is where the matrix puts it.
        let corners = |solid: &Solid| solid.mesh().unwrap().vertices;
        let there = corners(&placed);
        for corner in corners(&shape) {
            let point =
                rows.map(|[x, y, z, away]| x * corner[0] + y * corner[1] + z * corner[2] + away);
            let near =
                |other: &&[f64; 3]| (0..3).all(|axis| (other[axis] - point[axis]).abs() < 1e-6);
            assert!(
                there.iter().any(|other| near(&other)),
                "{scale} {mirror} {corner:?}"
            );
        }
    }
    // Stretched, skewed or flattened, it wouldn't be the same kind of exact shape.
    for rows in [
        [
            [2.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        [
            [1.0, 0.5, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        [[0.0; 4], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        [[f64::NAN; 4]; 3],
    ] {
        assert_eq!(shape.placed(&rows).err(), Some(CadError::Invalid));
    }
}

#[test]
fn one_step_file_holds_several_solids() {
    let solids = [
        block([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]),
        block([20.0, 0.0, 0.0], [1.0; 3]),
        cylinder(),
    ];
    let mut back = Solid::from_step(&Solid::all_to_step(&solids).unwrap()).unwrap();
    assert_eq!(back.len(), 3);
    back.sort_by(|a, b| a.volume().total_cmp(&b.volume()));
    close(back[0].volume(), 1.0, 1e-9);
    close(back[1].volume(), 120.0, 1e-9);
    has_bounds(&back[1], [1.0, 2.0, 3.0], [5.0, 7.0, 9.0]);
    has_bounds(&back[2], [-16.0, -23.0, 8.0], [24.0, 17.0, 43.0]);
}

#[test]
fn cuts_that_leave_no_single_solid_are_refused() {
    let block = Solid::cuboid([10.0, 10.0, 10.0]).unwrap();
    let everything = Solid::cylinder([5.0, 5.0, -1.0], [0.0, 0.0, 12.0], 20.0).unwrap();
    assert!(block.cut(&everything).is_err());

    // A plate cut across its full width falls into two pieces.
    let plate = Solid::cuboid([40.0, 4.0, 2.0]).unwrap();
    let across = Solid::cylinder([20.0, -5.0, 1.0], [0.0, 14.0, 0.0], 3.0).unwrap();
    assert_eq!(plate.cut(&across).err(), Some(CadError::Invalid));
}

/// These are 20 mm cubes written by the Python version's OCCT, which also calls all four
/// damaged ones invalid. The undamaged one shows the refusals aren't about the file format.
#[test]
fn damaged_solids_are_refused() {
    let good = Solid::from_brep(include_bytes!("fixtures/good.brep.bin")).unwrap();
    close(good[0].volume(), 8000.0, 1e-6);

    let damaged: [(&str, &[u8]); 4] = [
        (
            "moved vertex",
            include_bytes!("fixtures/moved-vertex.brep.bin"),
        ),
        (
            "missing face",
            include_bytes!("fixtures/missing-face-open.brep.bin"),
        ),
        (
            "missing face, marked closed",
            include_bytes!("fixtures/missing-face-claims-closed.brep.bin"),
        ),
        (
            "repeated face",
            include_bytes!("fixtures/repeated-face.brep.bin"),
        ),
    ];
    for (name, bytes) in damaged {
        assert_eq!(refusal(bytes), Some(CadError::Invalid), "{name}");
    }
}

#[test]
fn unreadable_and_oversized_input_is_refused() {
    assert!(Solid::from_step(b"").is_err());
    assert!(Solid::from_step(b"not a STEP file").is_err());
    assert!(Solid::from_step(&CYLINDER[..CYLINDER.len() / 2]).is_err());
    assert!(refusal(b"not a B-rep").is_some());
    let oversized = vec![b' '; MAX_FILE_BYTES + 1];
    assert_eq!(Solid::from_step(&oversized).err(), Some(CadError::TooLarge));
    assert_eq!(refusal(&oversized), Some(CadError::TooLarge));
}

#[test]
fn impossible_dimensions_are_refused() {
    for size in [[0.0, 1.0, 1.0], [1.0, -1.0, 1.0], [1.0, 1.0, f64::NAN]] {
        assert!(Solid::cuboid(size).is_err());
    }
    assert!(Solid::cylinder([0.0; 3], [0.0; 3], 1.0).is_err());
    assert!(Solid::cylinder([0.0; 3], [0.0, 0.0, 1.0], 0.0).is_err());
    assert!(cylinder().rotated([0.0; 3], 1.0).is_err());
}

/// OCCT throws on sizes at or below 1e-7 mm. That must come back as an error, not end the program.
#[test]
fn sizes_too_small_or_large_for_the_kernel_are_refused() {
    for tiny in [f64::MIN_POSITIVE, 1e-8, 1e-7, 1e9, f64::INFINITY] {
        assert!(Solid::cuboid([tiny, 1.0, 1.0]).is_err(), "box side {tiny}");
        assert!(
            Solid::cylinder([0.0; 3], [0.0, 0.0, tiny], 1.0).is_err(),
            "height {tiny}"
        );
        assert!(
            Solid::cylinder([0.0; 3], [0.0, 0.0, 1.0], tiny).is_err(),
            "radius {tiny}"
        );
        let block = Solid::cuboid([10.0; 3]).unwrap();
        assert!(block.fillet_upright_edges(tiny).is_err(), "fillet {tiny}");
        assert!(block.chamfer_upright_edges(tiny).is_err(), "bevel {tiny}");
    }
    assert!(Solid::cylinder([1e9, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0).is_err());
    assert!(Solid::cuboid([0.001; 3]).is_ok());
}

/// The Python version makes 332 triangles for both sizes, because its detail scales with the part.
#[test]
fn mesh_detail_scales_with_the_part_as_in_python() {
    for radius in [20.0, 200.0] {
        let round = Solid::cylinder([0.0; 3], [0.0, 0.0, 35.0], radius).unwrap();
        assert_eq!(
            round.mesh().unwrap().triangles.len(),
            332,
            "radius {radius}"
        );
    }
}

/// Once matching corners are joined, each edge must be used once in each direction.
#[test]
fn mesh_is_closed_and_faces_outward() {
    let mesh = cylinder().mesh().unwrap();
    let mut ids = HashMap::new();
    let joined: Vec<usize> = mesh
        .vertices
        .iter()
        .map(|v| {
            let next = ids.len();
            *ids.entry(v.map(|x| (x * 1e7).round() as i64))
                .or_insert(next)
        })
        .collect();
    let mut edges: HashMap<(usize, usize), usize> = HashMap::new();
    let mut volume = 0.0;
    for t in &mesh.triangles {
        for k in 0..3 {
            *edges
                .entry((joined[t[k]], joined[t[(k + 1) % 3]]))
                .or_default() += 1;
        }
        let [a, b, c] = t.map(|i| mesh.vertices[i]);
        volume += (a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
    }
    assert!(
        edges
            .iter()
            .all(|((a, b), n)| *n == 1 && edges.get(&(*b, *a)) == Some(&1))
    );
    // Flat facets inside a round wall: slightly under the true volume, and positive.
    let exact = PI * 400.0 * 35.0;
    assert!(
        volume < exact && volume > exact * 0.99,
        "mesh volume {volume}, exact {exact}"
    );
}

/// Two blocks side by side with half a hole each, joined without cleaning up after it, are what many
/// CAD programs write.
#[test]
fn pieces_of_one_side_count_together() {
    let hole = |solid: Solid| {
        let drill = Solid::cylinder([20.0, 10.0, -1.0], [0.0, 0.0, 12.0], 3.0).unwrap();
        solid.cut(&drill).unwrap()
    };
    let left = hole(block([0.0, 0.0, 0.0], [20.0, 20.0, 10.0]));
    let right = hole(block([20.0, 0.0, 0.0], [20.0, 20.0, 10.0]));
    let joined = Solid::join(&[left, right]).unwrap().remove(0);
    let kinds = |solid: &Solid, kind| solid.faces().iter().filter(|f| f.kind == kind).count();
    let pieces = kinds(&joined, FaceKind::Cylinder);

    let whole = hole(block([0.0, 0.0, 0.0], [40.0, 20.0, 10.0]));
    for solid in [joined, whole] {
        let mesh = solid.mesh().unwrap();
        let mut found = [0; 2];
        for triangle in &mesh.triangles {
            let corners = triangle.map(|corner| mesh.vertices[corner]);
            let side = solid.side_of(corners).unwrap();
            match side.form {
                SideForm::Round { radius, hollow, .. } => {
                    assert!(hollow);
                    close(radius, 3.0, 1e-9);
                    close(side.area, 2.0 * PI * 3.0 * 10.0, 1e-6);
                    found[0] += 1;
                }
                SideForm::Flat { facing } if facing[2] > 0.5 => {
                    close(side.area, 800.0 - 9.0 * PI, 1e-6);
                    assert_eq!(side.openings, 1);
                    for (got, want) in side.middle.into_iter().zip([20.0, 10.0, 10.0]) {
                        close(got, want, 1e-6);
                    }
                    found[1] += 1;
                }
                _ => {}
            }
        }
        assert!(found[0] > 0 && found[1] > 0);
    }
    println!("the joined one has {pieces} round pieces");
}

/// Where two round sides meet, all corners of a triangle can be on both.
#[test]
fn a_triangle_is_on_the_side_that_its_middle_is_on() {
    let rod = |on, along, radius| Solid::cylinder(on, along, radius).unwrap();
    // A hole that only grazes a rod, and one that goes down into a rod lying on its side.
    let upright = rod([20.0, 20.0, 0.0], [0.0, 0.0, 10.0], 16.5);
    let lying = rod([22.0, 26.0, 12.0], [14.5, 0.0, 0.0], 12.5);
    let holes = [
        (upright, rod([0.0, 0.0, 1.0], [0.0, 40.0, 0.0], 5.0)),
        (lying, rod([27.0, 22.0, 9.0], [0.0, 0.0, 17.0], 9.5)),
    ];
    for (rod, hole) in holes {
        let solid = rod.cut(&hole).unwrap();
        let mesh = solid.mesh().unwrap();
        let mut kinds = [0; 2];
        for triangle in &mesh.triangles {
            let corners = triangle.map(|corner| mesh.vertices[corner]);
            let [a, b, c] = corners.map(DVec3::from);
            let (middle, out) = ((a + b + c) / 3.0, (b - a).cross(c - a));
            let Some(side) = solid.side_of(corners) else {
                // A speck can lean so much that it's on neither.
                assert!(out.length() < 0.05, "{middle}");
                continue;
            };
            if let SideForm::Round {
                axis,
                on,
                radius,
                hollow,
                ..
            } = side.form
            {
                let away = (middle - DVec3::from(on)).reject_from_normalized(DVec3::from(axis));
                close(away.length(), radius, radius * 0.003 + 2e-3);
                assert_eq!(hollow, out.dot(away) < 0.0, "{middle}");
                kinds[usize::from(hollow)] += 1;
            }
        }
        assert!(kinds.iter().all(|kind| *kind > 20), "{kinds:?}");
    }
}

/// Every different side that the triangles of a solid's mesh are on.
fn sides(solid: &Solid) -> Vec<Side> {
    let mesh = solid.mesh().unwrap();
    let mut found: Vec<Side> = Vec::new();
    for triangle in &mesh.triangles {
        let side = solid.side_of(triangle.map(|corner| mesh.vertices[corner]));
        let side = side.expect("every triangle is on a side");
        let same = |other: &Side| {
            let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
            near(side.area, other.area) && (0..3).all(|i| near(side.middle[i], other.middle[i]))
        };
        if !found.iter().any(same) {
            found.push(side);
        }
    }
    found
}

/// Radius, length, whether it goes all around and whether it's a hole, of each round side.
fn round_sides(solid: &Solid) -> Vec<(f64, f64, bool, bool)> {
    let mut found: Vec<_> = sides(solid)
        .iter()
        .filter_map(|side| match side.form {
            SideForm::Round {
                radius,
                length,
                whole,
                hollow,
                ..
            } => Some((radius, length, whole, hollow)),
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.partial_cmp(b).unwrap());
    found
}

#[track_caller]
fn has_round_sides(solid: &Solid, expected: &[(f64, f64, bool, bool)]) {
    let found = round_sides(solid);
    let same = found.len() == expected.len()
        && found.iter().zip(expected).all(|(a, b)| {
            (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-3 && (a.2, a.3) == (b.2, b.3)
        });
    assert!(same, "{found:?} isn't {expected:?}");
}

fn rod(start: [f64; 3], length: f64, radius: f64) -> Solid {
    Solid::cylinder(start, [0.0, 0.0, length], radius).unwrap()
}

/// What's in both of them.
fn shared(one: &Solid, other: &Solid) -> Solid {
    one.cut(&one.cut(other).unwrap()).unwrap()
}

#[test]
fn only_what_goes_all_the_way_around_is_whole() {
    let plate = block([0.0; 3], [40.0, 20.0, 5.0]);
    has_round_sides(
        &plate.cut(&rod([20.0, 10.0, -1.0], 9.0, 4.0)).unwrap(),
        &[(4.0, 5.0, true, true)],
    );
    // A shallow groove in the side: about 20° of a large circle.
    let groove = plate.cut(&rod([20.0, 49.5, -1.0], 9.0, 30.0)).unwrap();
    has_round_sides(&groove, &[(30.0, 5.0, false, true)]);
    // Two arcs that meet, inside and outside.
    let lens = shared(
        &rod([12.0, 0.0, 0.0], 5.0, 20.0),
        &rod([-12.0, 0.0, 0.0], 5.0, 20.0),
    );
    has_round_sides(&lens, &[(20.0, 5.0, false, false); 2]);
    let tool = lens
        .placed(&[
            [0.5, 0.0, 0.0, 20.0],
            [0.0, 0.5, 0.0, 10.0],
            [0.0, 0.0, 0.5, 4.0],
        ])
        .unwrap();
    has_round_sides(&plate.cut(&tool).unwrap(), &[(10.0, 1.0, false, true); 2]);
    // A ring with a slot of half a millimetre in it.
    let ring = rod([0.0; 3], 6.0, 10.0)
        .cut(&rod([0.0, 0.0, -1.0], 9.0, 8.0))
        .unwrap();
    has_round_sides(&ring, &[(8.0, 6.0, true, true), (10.0, 6.0, true, false)]);
    let slot = block([0.0, -0.25, -1.0], [20.0, 0.5, 9.0]);
    let slotted = ring.cut(&slot).unwrap();
    has_round_sides(
        &slotted,
        &[(8.0, 6.0, false, true), (10.0, 6.0, false, false)],
    );
    // Rounded corners.
    let soft = plate.fillet_upright_edges(3.0).unwrap();
    let corners = round_sides(&soft);
    assert!(corners.iter().all(|corner| *corner == corners[0]));
    assert!(!corners[0].2 && !corners[0].3, "{corners:?}");
    // A hole across a rod leaves both of them whole.
    let across = Solid::cylinder([-20.0, 0.0, 15.0], [40.0, 0.0, 0.0], 3.0).unwrap();
    let crossed = round_sides(&rod([0.0; 3], 30.0, 10.0).cut(&across).unwrap());
    let kinds = crossed.iter().map(|side| (side.0.round(), side.2, side.3));
    assert_eq!(
        kinds.collect::<Vec<_>>(),
        [(3.0, true, true), (10.0, true, false)]
    );
}

#[test]
fn what_stands_on_a_side_isnt_a_hole_in_it() {
    let mut parts = vec![block([0.0; 3], [40.0, 30.0, 5.0])];
    for [x, y] in [[6.0, 6.0], [34.0, 6.0], [6.0, 24.0], [34.0, 24.0]] {
        parts.push(rod([x, y, 4.0], 5.0, 2.0));
    }
    parts.push(block([18.0, 4.0, 4.0], [4.0, 4.0, 6.0]));
    let studs = Solid::join(&parts).unwrap().remove(0);
    let top = |solid: &Solid| {
        let up = |side: &&Side| {
            matches!(side.form, SideForm::Flat { facing } if facing[2] > 0.5)
                && (side.middle[2] - 5.0).abs() < 1e-6
        };
        let sides = sides(solid);
        let found: Vec<_> = sides.iter().filter(up).collect();
        assert_eq!(found.len(), 1);
        found[0].openings
    };
    assert_eq!(top(&studs), 0);
    // A round hole all the way through, a square pocket, and a hole down through one of the studs.
    let holes = studs.cut(&rod([20.0, 20.0, -1.0], 9.0, 3.0)).unwrap();
    let holes = holes
        .cut(&block([10.0, 12.0, 3.0], [4.0, 5.0, 9.0]))
        .unwrap();
    let holes = holes.cut(&rod([6.0, 6.0, -1.0], 20.0, 1.0)).unwrap();
    assert_eq!(top(&holes), 2);
}

#[test]
fn arcs_go_around_if_nothing_is_missing() {
    let quarter = |n: f64| (n * PI / 2.0, (n + 1.0) * PI / 2.0);
    let all = vec![quarter(0.0), quarter(1.0), quarter(2.0), quarter(3.0)];
    assert!(goes_around(all.clone(), 1e-6));
    for missing in 0..4 {
        let mut some = all.clone();
        some.remove(missing);
        assert!(!goes_around(some, 1e-6), "{missing}");
    }
    // One that starts right before the end of the circle, and one that starts exactly there.
    let turned = [0.5, 1.5, 2.5, 3.5].map(quarter);
    assert!(goes_around(turned.to_vec(), 1e-6));
    let last = [quarter(1.0), quarter(2.0), quarter(3.0), quarter(4.0)];
    assert!(goes_around(last.to_vec(), 1e-6));
    assert!(!goes_around(vec![(0.0, 2.0 * PI - 0.01)], 1e-3));
    assert!(goes_around(vec![(3.0, 3.0 + 2.0 * PI)], 1e-6));
    assert!(!goes_around(Vec::new(), 1e-6));
}
