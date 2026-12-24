mod common;

use common::describe;
use serde_json::json;
use std::fs;
use studio_mesh::{MAX_TRIANGLES, Mesh, MeshError, Unit};
use studio_reference::{Answer, cases, differences};

/// A cube's corners, and two outward-facing triangles for each side.
const CORNERS: [[f64; 3]; 8] = [
    [0.0, 0.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0],
    [0.0, 1.0, 1.0],
    [1.0, 0.0, 0.0],
    [1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0],
    [1.0, 1.0, 1.0],
];
const CUBE: [[u32; 3]; 12] = [
    [0, 1, 3],
    [0, 3, 2],
    [4, 6, 7],
    [4, 7, 5],
    [0, 4, 5],
    [0, 5, 1],
    [2, 3, 7],
    [2, 7, 6],
    [0, 2, 6],
    [0, 6, 4],
    [1, 5, 7],
    [1, 7, 3],
];

#[test]
fn every_recorded_stl_matches_python() {
    let (mut read, mut refused) = (0, 0);
    for case in cases().unwrap() {
        if !case.name.ends_with(".stl") {
            continue;
        }
        let unit = match case.units.as_str() {
            "mm" => Unit::Millimetre,
            "inch" => Unit::Inch,
            other => panic!("{}: unknown unit {other}", case.name),
        };
        let result = Mesh::from_stl(&fs::read(&case.path).unwrap(), unit);
        match case.answer {
            Answer::Refused(reason) => {
                assert!(
                    result.is_err(),
                    "{}: Python refused it: {reason}",
                    case.name
                );
                refused += 1;
            }
            Answer::Scene(scene) => {
                let mesh = result.unwrap_or_else(|error| panic!("{}: {error}", case.name));
                let actual = describe(&mesh, &mesh.bounds());
                let mut expected = json!({});
                for key in actual.as_object().unwrap().keys() {
                    expected[key] = scene["objects"][0][key].clone();
                }
                // Python lists checks it doesn't run. The Rust app shows those itself.
                let report = expected["geometryReport"].as_object_mut().unwrap();
                report.retain(|_, value| value != "notTested");
                assert_eq!(
                    differences(&expected, &actual, 1e-12),
                    [""; 0],
                    "{}",
                    case.name
                );
                read += 1;
            }
        }
    }
    assert_eq!((read, refused), (20, 5));
}

fn text_stl(facets: &str) -> Vec<u8> {
    format!("solid test\n{facets}endsolid test\n").into_bytes()
}

const FACET: &str =
    "facet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\n";

fn read(bytes: &[u8]) -> Result<Mesh, MeshError> {
    Mesh::from_stl(bytes, Unit::Millimetre)
}

#[test]
fn text_layout_is_flexible_but_nothing_may_be_missing_or_added() {
    let good = text_stl(FACET);
    let plain = read(&good).unwrap();
    let text = String::from_utf8(good.clone()).unwrap();
    for same in [
        text.replace('\n', "\r\n"),
        text.replace('\n', "\n\n  "),
        text.replace("vertex ", "\tvertex   "),
        text.replace("vertex 1 0 0", "vertex +1.0E0 -0 .0"),
        text.replace("vertex 1", "vertex\u{b}1\u{1c}")
            .replace("outer loop", "outer\u{c}\u{1f}loop"),
        text.replace(
            "solid test\nfacet",
            &format!("solid test\n{}\nfacet", " ".repeat(4095)),
        ),
        text.trim_end().to_owned(),
    ] {
        assert_eq!(read(same.as_bytes()).unwrap(), plain, "{same:?}");
    }

    for bad in [
        "".to_owned(),
        "solid".to_owned(),
        text.replace("solid test\nfacet", "facet"),
        text.replace("endsolid test\n", ""),
        text.replace("endloop\n", ""),
        text.replace("endfacet\n", ""),
        text.replace("outer loop", "outer"),
        text.replace("vertex 0 1 0\n", ""),
        text.replace("vertex 0 1 0", "vertex 0 1"),
        text.replace("vertex 0 1 0", "vertex 0 1 0 0"),
        text.replace("vertex 0 1 0", "vertex 0 one 0"),
        text.replace("solid test\nfacet", "solid t\u{e9}st\nfacet"),
        format!("{text}{FACET}"),
        format!("{text}\u{e9}"),
        text.replace(
            "solid test\nfacet",
            &format!("solid {}\nfacet", "x".repeat(5000)),
        ),
        text.replace(
            "solid test\nfacet",
            &format!("solid test\n{}\nfacet", " ".repeat(4096)),
        ),
    ] {
        assert_eq!(read(bad.as_bytes()), Err(MeshError::BadStl), "{bad:?}");
    }
    assert_eq!(read(&text_stl("")), Err(MeshError::NoTriangles));
}

#[test]
fn unusable_coordinates_are_refused() {
    let with =
        |value: &str| text_stl(&FACET.replace("vertex 1 0 0", &format!("vertex {value} 0 0")));
    for bad in ["nan", "inf", "-inf", "1e999", "1000001", "-1000001"] {
        assert_eq!(read(&with(bad)), Err(MeshError::BadCoordinate), "{bad}");
    }
    assert!(read(&with("1000000")).is_ok());
    // Fine as millimetres, too far away as metres.
    let far = with("2000");
    assert!(read(&far).is_ok());
    assert_eq!(
        Mesh::from_stl(&far, Unit::Metre),
        Err(MeshError::BadCoordinate)
    );
}

fn binary_stl(count: u32) -> Vec<u8> {
    let mut bytes = vec![0; 80];
    // Real exporters do this, so "solid" can't be what decides the kind of file.
    bytes[..5].copy_from_slice(b"solid");
    bytes.extend(count.to_le_bytes());
    for i in 0..count {
        // So close that none of them is too far away.
        let row = i as f32 * 0.25;
        let corners = [[0.0, row, 0.0], [1.0, row, 0.0], [0.0, row, 1.0]];
        bytes.extend([0; 12]);
        bytes.extend(
            corners
                .iter()
                .flatten()
                .flat_map(|value| value.to_le_bytes()),
        );
        bytes.extend([0; 2]);
    }
    bytes
}

#[test]
fn a_binary_file_may_start_with_solid_and_has_a_triangle_limit() {
    assert_eq!(read(&binary_stl(3)).unwrap().report().components, 3);
    let limit = MAX_TRIANGLES as u32;
    assert_eq!(
        read(&binary_stl(limit)).unwrap().report().triangles,
        MAX_TRIANGLES
    );
    assert_eq!(
        read(&binary_stl(limit + 1)),
        Err(MeshError::TooManyTriangles)
    );
    assert_eq!(read(&binary_stl(0)), Err(MeshError::NoTriangles));
}

#[test]
fn corners_at_the_same_place_are_joined_and_unused_ones_dropped() {
    let vertices = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [-0.0, 0.0, -0.0],
        [9.0; 3],
        [1.0, 1.0, 0.0],
    ];
    let mesh = Mesh::new(&vertices, &[[0, 1, 2], [3, 2, 5]]).unwrap();
    assert_eq!(mesh.vertices().len(), 4);
    assert_eq!(mesh.bounds().max, [1.0, 1.0, 0.0]);
    // Triangles and their corners keep their order.
    let first: Vec<_> = mesh.corners().next().unwrap().to_vec();
    assert_eq!(first, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    assert_eq!(
        Mesh::new(&vertices, &[[0, 1, 6]]),
        Err(MeshError::MissingVertex)
    );
}

#[test]
fn defects_are_counted() {
    let cube = Mesh::new(&CORNERS, &CUBE).unwrap().report();
    assert_eq!((cube.watertight, cube.volume), (true, Some(1.0)));

    // Inside out: closed and consistent, but its volume would be negative.
    let inside_out = CUBE.map(|[a, b, c]| [a, c, b]);
    let report = Mesh::new(&CORNERS, &inside_out).unwrap().report();
    assert_eq!(
        (report.watertight, report.winding_consistent, report.volume),
        (true, true, None)
    );

    // A fin: a third triangle on an edge that already has two, and touching nothing else.
    let mut corners = CORNERS.to_vec();
    corners.push([-1.0, 0.0, 0.5]);
    let mut fin = CUBE.to_vec();
    fin.push([0, 1, 8]);
    let report = Mesh::new(&corners, &fin).unwrap().report();
    assert_eq!(
        (
            report.non_manifold_edges,
            report.boundary_edges,
            report.components
        ),
        (1, 2, 1)
    );

    // A triangle with two corners at the same place has no area.
    let mut sliver = CUBE.to_vec();
    sliver.push([0, 0, 1]);
    let report = Mesh::new(&CORNERS, &sliver).unwrap().report();
    assert_eq!(
        (report.degenerate, report.watertight, report.volume),
        (1, false, None)
    );

    // Two cubes that touch at one corner are still two pieces.
    let mut corners = CORNERS.to_vec();
    corners.extend(CORNERS.map(|corner| corner.map(|value| value + 1.0)));
    let mut both = CUBE.to_vec();
    both.extend(CUBE.map(|triangle| triangle.map(|index| index + 8)));
    let report = Mesh::new(&corners, &both).unwrap().report();
    assert_eq!(
        (report.components, report.vertices, report.volume),
        (2, 15, Some(2.0))
    );
}

/// Cubes with outward or, for a negative size, inward faces.
fn cubes(cubes: &[([f64; 3], f64)]) -> Mesh {
    let (mut vertices, mut triangles) = (Vec::new(), Vec::new());
    for &(at, size) in cubes {
        let base = vertices.len() as u32;
        vertices.extend(CORNERS.map(|corner| {
            std::array::from_fn::<_, 3, _>(|axis| at[axis] + corner[axis] * size.abs())
        }));
        triangles.extend(CUBE.map(|[a, b, c]| {
            let [b, c] = if size < 0.0 { [c, b] } else { [b, c] };
            [a + base, b + base, c + base]
        }));
    }
    Mesh::new(&vertices, &triangles).unwrap()
}

/// A careless sum would lose digits in all of these.
#[test]
fn volume_is_accurate_far_from_the_origin_and_for_scattered_parts() {
    let far = cubes(&[([900_000.0; 3], 16.0)]);
    let scattered = cubes(&[
        ([0.0; 3], 0.5),
        ([4999.0; 3], 0.5),
        ([0.0, 0.0, 4999.0], 0.5),
    ]);
    let hollow = cubes(&[
        ([0.0; 3], 400_000.0),
        ([-900_000.0; 3], -400_000.0),
        ([500_000.0; 3], 2.0),
    ]);
    for (mesh, volume) in [(far, 4096.0), (scattered, 0.375), (hollow, 8.0)] {
        assert_eq!(mesh.report().volume, Some(volume));
    }
}

#[test]
fn a_written_file_reads_back_as_the_same_mesh() {
    for case in cases().unwrap() {
        if !case.name.ends_with(".stl") {
            continue;
        }
        let Ok(mesh) = Mesh::from_stl(&fs::read(&case.path).unwrap(), Unit::Inch) else {
            continue;
        };
        let written = mesh.to_stl();
        assert_eq!(read(&written).unwrap(), mesh, "{}", case.name);
        assert_eq!(written.len(), 84 + 50 * mesh.triangles().len());
    }
    // The stored direction of each triangle is right too, for programs that use it.
    let written = Mesh::new(&CORNERS, &CUBE).unwrap().to_stl();
    let normal: Vec<_> = written[84..96]
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    assert_eq!(normal, [-1.0, 0.0, 0.0]);
}
