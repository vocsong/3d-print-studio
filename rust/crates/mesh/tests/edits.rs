mod common;

use common::describe;
use serde_json::{Value, json};
use std::{cell::Cell, fs};
use studio_mesh::{Combine, Keep, Mesh, MeshError, Model, Repair, Transform, Unit};
use studio_reference::{Edit, cases, differences, edits};

/// The objects in a test model, and where they are.
fn objects(name: &str) -> Vec<(Mesh, Transform)> {
    let case = cases().unwrap().into_iter().find(|case| case.name == name);
    let bytes = fs::read(case.unwrap().path).unwrap();
    if name.ends_with(".stl") {
        let mesh = Mesh::from_stl(&bytes, Unit::Millimetre).unwrap();
        return vec![(mesh, Transform::IDENTITY)];
    }
    let model = Model::from_3mf(&bytes).unwrap();
    let objects = model.objects.into_iter();
    objects
        .map(|object| (object.mesh.as_ref().clone(), object.transform))
        .collect()
}

fn numbers(value: &Value) -> [f64; 3] {
    std::array::from_fn(|axis| value[axis].as_f64().unwrap())
}

/// What an edit makes, where it goes, and the added and removed triangles if they're known.
type Made = (Vec<Mesh>, Transform, Option<[usize; 2]>);

fn run(edit: &Edit) -> Result<Made, MeshError> {
    let all = objects(&edit.model);
    let chosen: Vec<_> = edit
        .objects
        .iter()
        .map(|&position| &all[position])
        .collect();
    let (mesh, transform) = chosen[0];
    let settings = &edit.parameters;
    let flag = |key: &str, usual: bool| settings[key].as_bool().unwrap_or(usual);
    let in_place = |meshes| Ok((meshes, Transform::IDENTITY, None));
    match edit.operation.as_str() {
        "boolean" => {
            let how = match settings["type"].as_str().unwrap() {
                "union" => Combine::Join,
                "difference" => Combine::Subtract,
                _ => Combine::Intersect,
            };
            let placed: Result<Vec<_>, _> = chosen.iter().map(|(m, t)| m.placed(t)).collect();
            in_place(vec![Mesh::combine(how, &placed?)?])
        }
        "planeCut" => {
            let keep = match settings["keep"].as_str() {
                Some("positive") => Keep::Front,
                Some("negative") => Keep::Back,
                _ => Keep::Both,
            };
            let (point, normal) = (numbers(&settings["point"]), numbers(&settings["normal"]));
            in_place(mesh.placed(transform)?.cut(point, normal, keep)?)
        }
        "remesh" => {
            let mesh = mesh.simplify(settings["tolerance"].as_f64().unwrap())?;
            Ok((vec![mesh], *transform, None))
        }
        "repair" => {
            let repaired = mesh.repair(Repair {
                fix_normals: flag("fixNormals", true),
                fill_small_holes: flag("fillSmallHoles", false),
                smallest_piece: settings["minComponentFaces"].as_u64().unwrap_or(1) as usize,
            })?;
            let counts = [repaired.added, repaired.removed];
            Ok((vec![repaired.mesh], *transform, Some(counts)))
        }
        "splitComponents" => Ok((mesh.split_pieces()?, *transform, None)),
        "removeComponents" => {
            let ids = settings["componentIds"].as_array().unwrap().iter();
            let removed: Vec<_> = ids
                .map(|id| id.as_str().unwrap()[2..].parse().unwrap())
                .collect();
            let left = mesh.without_pieces(&removed)?;
            let counts = [0, mesh.triangles().len() - left.triangles().len()];
            Ok((vec![left], *transform, Some(counts)))
        }
        other => panic!("unknown operation {other}"),
    }
}

#[test]
fn every_recorded_edit_matches_python() {
    for edit in edits().unwrap() {
        let result = run(&edit);
        if let Some(reason) = edit.answer["refused"].as_str() {
            let name = &edit.name;
            assert!(result.is_err(), "{name}: Python refused it: {reason}");
            continue;
        }
        let (meshes, transform, counts) =
            result.unwrap_or_else(|error| panic!("{}: {error}", edit.name));
        let mut made = Vec::new();
        for mesh in &meshes {
            made.push(describe(mesh, &mesh.placed_bounds(&transform).unwrap()));
        }
        let mut actual = json!({ "made": made });
        if let Some([added, removed]) = counts {
            actual["addedFaces"] = added.into();
            actual["removedFaces"] = removed.into();
        }
        let mut expected = edit.answer.clone();
        // Python may start a patch at another of its corners. Everything else must match.
        if counts.is_some_and(|[added, _]| added > 0) {
            for item in [&mut actual, &mut expected] {
                item["made"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("trianglesSha256");
            }
        }
        for item in expected["made"].as_array_mut().unwrap() {
            let item = item.as_object_mut().unwrap();
            assert_eq!(
                differences(
                    &item.remove("matrix").unwrap(),
                    &common::matrix(&transform),
                    1e-12
                ),
                [""; 0],
                "{}",
                edit.name
            );
            let report = item["geometryReport"].as_object_mut().unwrap();
            report.retain(|_, value| value != "notTested");
        }
        assert_eq!(
            differences(&expected, &actual, 1e-9),
            [""; 0],
            "{}",
            edit.name
        );
    }
}

/// A closed box, facing outward.
fn block(at: [f64; 3], size: [f64; 3]) -> Mesh {
    let corners: Vec<_> = (0..8)
        .map(|corner| {
            std::array::from_fn(|axis| at[axis] + size[axis] * f64::from(corner >> axis & 1))
        })
        .collect();
    Mesh::new(&corners, &BLOCK).unwrap()
}

/// Corner 1 is along X from corner 0, corner 2 along Y and corner 4 along Z.
const BLOCK: [[u32; 3]; 12] = [
    [0, 2, 3],
    [0, 3, 1],
    [4, 5, 7],
    [4, 7, 6],
    [0, 1, 5],
    [0, 5, 4],
    [2, 6, 7],
    [2, 7, 3],
    [0, 4, 6],
    [0, 6, 2],
    [1, 3, 7],
    [1, 7, 5],
];

fn volume(mesh: &Mesh) -> f64 {
    let volume = mesh.report().volume.expect("closed and facing outward");
    (volume * 1e6).round() / 1e6
}

/// Fills holes in what's left of `triangles`, and says how many triangles that took.
fn fill(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> (Mesh, usize) {
    let options = Repair {
        fill_small_holes: true,
        ..Repair::default()
    };
    let mesh = Mesh::new(vertices, triangles).unwrap();
    let repaired = mesh.repair(options).unwrap();
    assert_eq!(repaired.removed, 0);
    (repaired.mesh, repaired.added)
}

/// Worked out by hand, so the answers don't depend on Python.
#[test]
fn joining_subtracting_and_cutting_give_the_right_volume() {
    let [a, b, apart] =
        [[0.0; 3], [5.0, 5.0, 5.0], [50.0, 0.0, 0.0]].map(|at| block(at, [10.0; 3]));
    let pair = [a.clone(), b.clone()];
    for (how, expected) in [
        (Combine::Join, 1875.0),
        (Combine::Subtract, 875.0),
        (Combine::Intersect, 125.0),
    ] {
        assert_eq!(volume(&Mesh::combine(how, &pair).unwrap()), expected);
    }
    // Every solid after the first is taken away.
    let far_corner = block([-1.0; 3], [3.0; 3]);
    let result = Mesh::combine(Combine::Subtract, &[a.clone(), b, far_corner]).unwrap();
    assert_eq!(volume(&result), 867.0);
    // Joining solids that only share a side leaves no wall between them, and simplifying then
    // removes the seam.
    let beside = block([10.0, 0.0, 0.0], [10.0; 3]);
    let result = Mesh::combine(Combine::Join, &[a.clone(), beside]).unwrap();
    assert_eq!((volume(&result), result.report().components), (2000.0, 1));
    assert_eq!(result.simplify(0.01).unwrap().report().triangles, 12);
    let nothing = Mesh::combine(Combine::Intersect, &[a.clone(), apart]);
    assert!(matches!(nothing, Err(MeshError::Edit(_))));
    for count in [0, 1, 9] {
        assert!(Mesh::combine(Combine::Join, &vec![a.clone(); count]).is_err());
    }

    // The length of the direction makes no difference.
    let cut = |keep| a.cut([0.0, 0.0, 3.0], [0.0, 0.0, 7.0], keep).unwrap();
    let both: Vec<_> = cut(Keep::Both).iter().map(volume).collect();
    assert_eq!(both, [700.0, 300.0]);
    assert_eq!(cut(Keep::Front), cut(Keep::Both)[..1]);
    assert_eq!(cut(Keep::Back), cut(Keep::Both)[1..]);
    for (point, direction) in [
        ([0.0, 0.0, 10.0], [0.0, 0.0, 1.0]),
        ([f64::NAN, 0.0, 5.0], [0.0, 0.0, 1.0]),
        ([1_000_001.0, 0.0, 5.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 5.0], [0.0, 0.0, 1_000_001.0]),
        ([0.0, 0.0, 5.0], [0.0, 0.0, f64::INFINITY]),
        ([0.0, 0.0, 5.0], [0.0; 3]),
    ] {
        assert!(a.cut(point, direction, Keep::Both).is_err());
    }
}

#[test]
fn a_mirrored_solid_still_faces_outward() {
    let mirror = Transform::new([
        [-2.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]);
    let placed = block([0.0; 3], [1.0, 2.0, 3.0])
        .placed(&mirror.unwrap())
        .unwrap();
    assert_eq!(volume(&placed), 12.0);
    assert_eq!(placed.bounds().min, [-1.0, 0.0, 0.0]);
}

#[test]
fn simplifying_keeps_the_shape_within_the_tolerance() {
    let cube = block([0.0; 3], [10.0; 3]);
    // Cutting and joining again leaves extra triangles only if they're needed.
    let halves = cube
        .cut([0.0, 0.0, 5.0], [0.0, 1.0, 1.0], Keep::Both)
        .unwrap();
    let whole = Mesh::combine(Combine::Join, &halves).unwrap();
    let simple = whole.simplify(0.01).unwrap();
    assert_eq!((volume(&simple), simple.report().triangles), (1000.0, 12));
    for bad in [0.0, 0.00009, 2.1, -1.0, f64::NAN, f64::INFINITY] {
        assert!(cube.simplify(bad).is_err(), "{bad}");
    }
}

#[test]
fn only_holes_with_three_or_four_sides_are_filled() {
    let cube = block([0.0; 3], [10.0; 3]);
    let corners: Vec<_> = cube
        .vertices()
        .iter()
        .map(|vertex| vertex.map(f64::from))
        .collect();
    let without = |missing: &[usize]| {
        let mut left = cube.triangles().to_vec();
        let mut missing = missing.to_vec();
        missing.sort_unstable();
        for position in missing.into_iter().rev() {
            left.remove(position);
        }
        left
    };
    // Every single triangle, and every pair.
    for a in 0..12 {
        let (filled, added) = fill(&corners, &without(&[a]));
        assert_eq!((volume(&filled), added), (1000.0, 1));
        for b in 0..a {
            let (filled, added) = fill(&corners, &without(&[a, b]));
            let report = filled.report();
            assert_eq!((report.watertight, added), (true, 2), "{a} {b}");
            assert!(report.volume.is_some());
        }
    }
    // A whole side is flat, so filling it restores the cube exactly.
    assert_eq!(volume(&fill(&corners, &without(&[0, 1])).0), 1000.0);
    // Three neighbours leave a hole with five sides.
    let five = without(&[0, 1, 4]);
    let (left, added) = fill(&corners, &five);
    assert_eq!((left.report().boundary_edges, added), (5, 0));
}

#[test]
fn filling_never_folds_a_loose_sheet_or_reuses_an_edge() {
    let corners = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.5, 0.5, 1.0],
    ];
    for sheet in [&[[0, 1, 2]][..], &[[0, 1, 2], [0, 2, 3]]] {
        assert_eq!(fill(&corners, sheet).1, 0);
    }
    // A square pyramid without its base. Either diagonal will do.
    let sides = [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
    let (filled, added) = fill(&corners, &sides);
    assert_eq!((volume(&filled), added), (0.333333, 2));

    // A fin already uses one diagonal, so the base has to use the other.
    for (fin, base) in [([0, 2, 5], [1, 3]), ([1, 3, 5], [0, 2])] {
        let mut corners = corners.to_vec();
        corners.push([0.5, 0.5, -1.0]);
        let mut triangles = sides.to_vec();
        // Joined to the pyramid, so it counts as the same piece.
        triangles.push(fin);
        let (filled, added) = fill(&corners, &triangles);
        assert_eq!(added, 2);
        let place = |corner: usize| corners[corner].map(|value| value as f32);
        let on_base = |triangle: &[[f32; 3]; 3]| base.iter().all(|&c| triangle.contains(&place(c)));
        assert_eq!(filled.corners().filter(on_base).count(), 2);
        assert_eq!(filled.report().non_manifold_edges, 0);
    }
}

#[test]
fn most_triangles_decide_which_way_an_open_or_separate_piece_faces() {
    let cube = block([0.0; 3], [10.0; 3]);
    let mut corners: Vec<_> = cube.vertices().iter().map(|v| v.map(f64::from)).collect();
    let up = |mesh: &Mesh| {
        let top = mesh
            .corners()
            .find(|t| t.iter().all(|corner| corner[2] == 10.0));
        let [a, b, c] = top.unwrap();
        (b[0] - a[0]) * (c[1] - a[1]) > (b[1] - a[1]) * (c[0] - a[0])
    };
    // Five sides of a box. Whichever two triangles face the wrong way, they're the ones turned.
    let open: Vec<_> = cube
        .triangles()
        .iter()
        .copied()
        .filter(|t| t.iter().any(|&corner| corners[corner as usize][2] > 0.0))
        .collect();
    assert_eq!(open.len(), 10);
    for a in 0..10 {
        for b in 0..a {
            let mut mixed = open.clone();
            mixed[a].reverse();
            mixed[b].reverse();
            let mesh = Mesh::new(&corners, &mixed).unwrap();
            let fixed = mesh.repair(Repair::default()).unwrap().mesh;
            assert!(fixed.report().winding_consistent && up(&fixed), "{a} {b}");
        }
    }

    // Two cubes. The first triangle of the second one faces the wrong way.
    corners.extend(corners.clone().iter().map(|[x, y, z]| [x + 20.0, *y, *z]));
    let mut both = cube.triangles().to_vec();
    both.extend(cube.triangles().iter().map(|t| t.map(|corner| corner + 8)));
    both[12].reverse();
    let mesh = Mesh::new(&corners, &both).unwrap();
    assert_eq!(
        volume(&mesh.repair(Repair::default()).unwrap().mesh),
        2000.0
    );
}

#[test]
fn pieces_to_remove_must_be_named_once_and_repairs_have_limits() {
    let pair = Mesh::combine(
        Combine::Join,
        &[block([0.0; 3], [1.0; 3]), block([5.0; 3], [2.0; 3])],
    )
    .unwrap();
    assert_eq!(volume(&pair.without_pieces(&[0]).unwrap()), 8.0);
    assert_eq!(volume(&pair.without_pieces(&[1]).unwrap()), 1.0);
    for bad in [&[][..], &[0, 0], &[0, 1], &[2], &[0; 129]] {
        assert!(matches!(pair.without_pieces(bad), Err(MeshError::Edit(_))));
    }
    let smallest = |smallest_piece| {
        pair.repair(Repair {
            smallest_piece,
            ..Repair::default()
        })
    };
    assert!(smallest(1).is_ok() && smallest(12).is_ok());
    for bad in [0, 13, 1001] {
        assert!(smallest(bad).is_err(), "{bad}");
    }
}

/// A cube with 1,000 hollows, and 1,000 small cubes next to it.
#[test]
fn thousands_of_pieces_are_found_quickly_and_the_search_can_be_stopped() {
    let cube = block([0.0; 3], [1.0; 3]);
    let (mut corners, mut triangles) = (Vec::new(), Vec::new());
    let mut add = |corner: [f64; 3], size: f64, hollow: bool| {
        let base = corners.len() as u32;
        corners.extend(cube.vertices().iter().map(|vertex| {
            std::array::from_fn::<_, 3, _>(|axis| corner[axis] + f64::from(vertex[axis]) * size)
        }));
        triangles.extend(cube.triangles().iter().map(|&[a, b, c]| {
            let [b, c] = if hollow { [c, b] } else { [b, c] };
            [a + base, b + base, c + base]
        }));
    };
    add([0.0; 3], 100.0, false);
    for number in 0..1000_u32 {
        let place = [number % 10, number / 10 % 10, number / 100];
        let place = place.map(|step| 5.0 + 9.0 * f64::from(step));
        add(place, 1.0, true);
        add([place[0] + 200.0, place[1], place[2]], 1.0, false);
    }
    let mesh = Mesh::new(&corners, &triangles).unwrap();

    let asked = Cell::new(0);
    let count = || {
        asked.set(asked.get() + 1);
        Ok::<_, ()>(())
    };
    let bodies = mesh.bodies_while(&count).unwrap();
    assert_eq!(bodies, mesh.bodies());
    assert_eq!(bodies.len(), 1001);
    assert_eq!(bodies[0].len(), 12 * 1001);
    assert!(asked.get() > 1000);
    let stop = || {
        asked.set(asked.get() + 1);
        Err("enough")
    };
    asked.set(0);
    assert_eq!(mesh.bodies_while(&stop), Err("enough"));
    assert_eq!(asked.get(), 1);

    let turned = Transform::new([
        [0.0, -2.0, 0.0, 7.0],
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 2.0, -1.0],
    ])
    .unwrap();
    for body in bodies.iter().step_by(300) {
        let alone = mesh.only(body).unwrap().placed_bounds(&turned).unwrap();
        assert_eq!(mesh.placed_bounds_of(body, &turned), alone);
    }
}

#[test]
fn holes_are_left_open_where_too_many_meet() {
    // Pyramids without a base, all touching at one corner of the base.
    let pyramids = |count: usize| {
        let (mut corners, mut triangles) = (vec![[0.0; 3]], Vec::new());
        for turn in 0..count {
            let angle = std::f64::consts::TAU * turn as f64 / count as f64;
            let at = |out: f64, side: f64, up: f64| {
                let (sin, cos) = angle.sin_cos();
                [out * cos - side * sin, out * sin + side * cos, up]
            };
            let first = corners.len() as u32;
            corners.extend([at(10.0, -1.0, 0.0), at(10.0, 1.0, 0.0), at(7.0, 0.0, 5.0)]);
            let [a, b, top] = [first, first + 1, first + 2];
            triangles.extend([[0, a, top], [a, b, top], [b, 0, top]]);
        }
        (corners, triangles)
    };
    for (count, filled) in [(1, 1), (4, 4), (5, 0)] {
        let (corners, triangles) = pyramids(count);
        assert_eq!(fill(&corners, &triangles).1, filled, "{count}");
    }
}

/// Turned, mirrored, and stretched by the same or by different amounts.
#[test]
fn a_transform_can_be_undone() {
    let (sin, cos) = 0.7f64.sin_cos();
    let transform = |[x, y, z]: [f64; 3]| {
        Transform::new([
            [cos * x, -sin * y, 0.0, 12.5],
            [sin * x, cos * y, 0.0, -4.0],
            [0.0, 0.0, z, 7.0],
        ])
        .unwrap()
    };
    for (sizes, even) in [
        ([1.0, 1.0, 1.0], true),
        ([25.4, 25.4, -25.4], true),
        ([0.5, 3.0, 1.0], false),
        ([1.0, 1.0, 40.0], false),
        ([-2.0, 1.0, 1.0], false),
    ] {
        let transform = transform(sizes);
        assert_eq!(transform.uniform_scale().is_some(), even, "{sizes:?}");
        for point in [[0.0; 3], [1.0, 2.0, 3.0], [-40.0, 0.25, 9.0]] {
            let back = transform.undo(transform.apply(point));
            for (found, expected) in back.iter().zip(point) {
                assert!(
                    (found - expected).abs() < 1e-12 * 100.0,
                    "{sizes:?} {back:?}"
                );
            }
        }
        // A step along the part, seen on the plate and back.
        let (from, to) = (transform.apply([0.0; 3]), transform.apply([0.0, 3.0, 4.0]));
        let way = transform.undo_direction([0, 1, 2].map(|axis| to[axis] - from[axis]));
        for (found, expected) in way.iter().zip([0.0, 0.6, 0.8]) {
            assert!((found - expected).abs() < 1e-12, "{sizes:?} {way:?}");
        }
    }
}
