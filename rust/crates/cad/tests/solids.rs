//! Expected numbers come from the Python version (CadQuery 2.8.0, OCCT 7.9.3) or from
//! geometry worked out by hand, never from this crate.

use std::{collections::HashMap, f64::consts::PI};
use studio_cad::{CadError, FaceKind, MAX_FILE_BYTES, Solid};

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
