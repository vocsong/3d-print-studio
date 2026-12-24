//! Compares with the plate reviews that the Python version made. That one stops at its first
//! find, and Rust lists them all, so the first find has to be in the list.

use serde_json::Value;
use std::{convert::Infallible, fs};
use studio_inspect::{PairReport, Report, Settings, Trouble, inspect};
use studio_manifold::{Operation, Solid};
use studio_mesh::{Mesh, Model, Transform, Unit};
use studio_reference::{cases, checks};

/// The parts of a recorded model. STEP files need the CAD library, so they're left out.
fn parts(name: &str) -> Option<Vec<(Mesh, Transform)>> {
    let case = cases().unwrap().into_iter().find(|case| case.name == name);
    let case = case.unwrap();
    let bytes = fs::read(&case.path).unwrap();
    let model = match name.rsplit_once('.').unwrap().1 {
        "stl" => {
            let unit = if case.units == "inch" {
                Unit::Inch
            } else {
                Unit::Millimetre
            };
            let mesh = Mesh::from_stl(&bytes, unit).unwrap();
            return Some(vec![(mesh, Transform::IDENTITY)]);
        }
        "3mf" => Model::from_3mf(&bytes),
        "glb" => Model::from_glb(&bytes),
        "gltf" => Model::from_gltf(&bytes),
        _ => return None,
    };
    let objects = model.unwrap().objects.into_iter();
    Some(
        objects
            .map(|object| (object.mesh.as_ref().clone(), object.transform))
            .collect(),
    )
}

fn look(parts: &[(Mesh, Transform)]) -> Report {
    look_with(parts, &Settings::default())
}

fn look_with(parts: &[(Mesh, Transform)], settings: &Settings) -> Report {
    let parts: Vec<_> = parts.iter().map(|(mesh, place)| (mesh, *place)).collect();
    let Ok(report) = inspect(&parts, settings, &|| Ok::<_, Infallible>(()));
    report
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

fn faces(value: &Value) -> [u32; 2] {
    serde_json::from_value(value["faceIndices"].clone()).unwrap()
}

/// Whether Python found something. Panics if it gave up.
fn found(value: &Value) -> bool {
    match value["state"].as_str().unwrap() {
        "unconfirmed" | "not-applicable" => false,
        "crossing" | "overlap" | "contact" | "observed" => true,
        other => panic!("{other}: {value}"),
    }
}

#[test]
fn it_finds_what_python_finds() {
    let (mut count, mut finds) = (0, [0; 12]);
    for check in checks().unwrap() {
        let Some(parts) = parts(&check.model) else {
            continue;
        };
        let name = &check.model;
        let report = look(&parts);
        let review = &check.review;
        let objects = review["objects"].as_array().unwrap();
        assert_eq!(report.parts.len(), objects.len(), "{name}");
        for (part, object) in report.parts.iter().zip(objects) {
            assert_eq!(part.pieces.len(), object["componentCount"], "{name}");
            let raised = part.pieces.iter().filter(|piece| piece.raised).count();
            assert_eq!(raised, object["aboveFirstLayerCount"], "{name}");
            finds[0] += usize::from(raised > 0);

            let (crossing, doubled) = (&object["surfaceCrossing"], &object["coplanarOverlap"]);
            let (flat, other) = (&object["coplanarContact"], &object["noncoplanarContact"]);
            let Trouble {
                crossing: crossings,
                doubled: doubles,
                touching,
                more,
            } = &part.trouble;
            assert!(!more);
            for (python, rust, kind) in [
                (vec![crossing], crossings, 1),
                (vec![doubled], doubles, 2),
                (vec![flat, other], touching, 3),
            ] {
                let any = python.iter().any(|python| found(python));
                assert_eq!(!rust.is_empty(), any, "{name}: {python:?} {rust:?}");
                for first in python.into_iter().filter(|python| found(python)) {
                    assert!(rust.contains(&faces(first)), "{name}: {first} {rust:?}");
                    finds[kind] += 1;
                }
            }

            // Python only cuts single, flawless pieces. Rust takes everything that's closed.
            let cuts = &object["sectionReview"];
            if cuts["state"] != "sampled" {
                continue;
            }
            let sections = part.sections.as_ref().unwrap();
            assert_eq!(sections.areas, cuts["examinedIslands"], "{name}");
            assert_eq!(sections.narrow.len(), cuts["narrowIslands"], "{name}");
            finds[4] += usize::from(!sections.narrow.is_empty());
            let residual = &object["sectionResidual"];
            let apart = &object["sectionSeparation"];
            for (python, rust, height, kind) in [
                (residual, &sections.thin, "zMm", 5),
                (apart, &sections.floating, "upperZMm", 6),
            ] {
                if python["state"] == "unavailable" {
                    continue;
                }
                assert_eq!(!rust.is_empty(), found(python), "{name}: {python} {rust:?}");
                if found(python) {
                    let near = |a: f64, b: &Value, by: f64| (a - number(b)).abs() <= by;
                    let bounds = &python["boundsMm"];
                    let same = rust.iter().any(|spot| {
                        near(spot.height, &python[height], 1e-4)
                            && near(spot.area, &python["areaMm2"], 1e-3)
                            && (0..2).all(|axis| {
                                near(spot.low[axis], &bounds["min"][axis], 1e-3)
                                    && near(spot.high[axis], &bounds["max"][axis], 1e-3)
                            })
                    });
                    assert!(same, "{name}: {python} {rust:?}");
                    finds[kind] += 1;
                }
            }
        }

        for (field, kind) in [
            ("placedCrossing", 7),
            ("placedCoplanar", 8),
            ("placedNoncoplanarContact", 9),
        ] {
            let python = &review[field];
            let list = |trouble: &Trouble| match python["state"].as_str() {
                Some("crossing") => trouble.crossing.clone(),
                Some("overlap") => trouble.doubled.clone(),
                _ => trouble.touching.clone(),
            };
            if found(python) {
                let [one, two] = [0, 1].map(|n| &python["witnesses"][n]);
                let [a, b] = [one, two].map(|w| w["object"].as_u64().unwrap() as usize);
                let faces = [one, two].map(|w| w["faceIndex"].as_u64().unwrap() as u32);
                let pair = report.pairs.iter().find(|pair| pair.parts == [a, b]);
                let pair = pair.unwrap_or_else(|| panic!("{name}: {python}"));
                assert!(list(&pair.trouble).contains(&faces), "{name}: {python}");
                finds[kind] += 1;
            } else if field == "placedCrossing" {
                assert!(
                    report
                        .pairs
                        .iter()
                        .all(|pair| pair.trouble.crossing.is_empty())
                );
            }
        }
        if [
            "placedCrossing",
            "placedCoplanar",
            "placedNoncoplanarContact",
        ]
        .iter()
        .all(|field| !found(&review[*field]))
        {
            // Python only compares surfaces, so it doesn't notice a part inside another one.
            for PairReport {
                parts: [a, b],
                overlap,
                trouble,
            } in &report.pairs
            {
                assert!(trouble.is_empty(), "{name}: {trouble:?}");
                let whole = |part: &usize| report.parts[*part].pieces[0].bounds;
                let shared = overlap.unwrap();
                assert!([a, b].map(whole).contains(&shared), "{name}: {shared:?}");
                finds[11] += 1;
            }
        }

        let open = &review["horizontalCentroidPath"];
        if open["state"] != "unavailable" {
            let overhangs = &report.parts[0].overhangs;
            // Python only looks below the middle of each triangle. The foot is under those, but
            // not under the last millimetre.
            let past_the_foot = name == "horizontal-face-foot.stl";
            assert_eq!(
                !overhangs.is_empty(),
                found(open) || past_the_foot,
                "{name}: {open} {overhangs:?}"
            );
            if past_the_foot {
                let [hangs] = &overhangs[..] else {
                    panic!("{overhangs:?}");
                };
                assert_eq!(hangs.height, 4.0);
                assert!(!hangs.whole && (hangs.area - 3.0).abs() < 0.3, "{hangs:?}");
            }
            if found(open) {
                let face = open["witness"]["faceIndex"].as_u64().unwrap() as u32;
                assert!(
                    overhangs.iter().any(|o| o.triangles.contains(&face)),
                    "{name}"
                );
                finds[10] += 1;
            }
        }
        count += 1;
    }
    assert!(count > 25, "{count}");
    // Each kind of find came up at least once.
    assert!(finds.iter().all(|finds| *finds > 0), "{finds:?}");
}

/// A ring with as many triangles as the spec's test model.
fn ring(across: f64) -> Mesh {
    divided::<402, 201>(across)
}

fn divided<const AROUND: usize, const ACROSS: usize>(across: f64) -> Mesh {
    let place = |i: usize, j: usize| {
        let turn = |step: usize, steps: usize| std::f64::consts::TAU * step as f64 / steps as f64;
        let (a, b) = (turn(i, AROUND), turn(j, ACROSS));
        let out = across + 20.0 * b.cos();
        [
            128.0 + out * a.cos(),
            128.0 + out * a.sin(),
            20.0 + 20.0 * b.sin(),
        ]
    };
    let corners = (0..AROUND * ACROSS).map(|n| place(n / ACROSS, n % ACROSS));
    let at = |i: usize, j: usize| (i % AROUND * ACROSS + j % ACROSS) as u32;
    let triangles = (0..AROUND * ACROSS).flat_map(|n| {
        let (i, j) = (n / ACROSS, n % ACROSS);
        let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
        [[a, b, c], [a, c, d]]
    });
    Mesh::new(&corners.collect::<Vec<_>>(), &triangles.collect::<Vec<_>>()).unwrap()
}

#[test]
#[ignore = "measures speed, so run it on its own, with --release"]
fn a_large_model_is_looked_at_quickly() {
    let time = |name: &str, parts: &[(Mesh, Transform)]| {
        let started = std::time::Instant::now();
        // As many cuts as the app asks for.
        let settings = Settings {
            cuts: 24,
            ..Settings::default()
        };
        let report = look_with(parts, &settings);
        let took = started.elapsed();
        let triangles: usize = parts.iter().map(|(mesh, _)| mesh.triangles().len()).sum();
        println!("{name}, {triangles} triangles: {took:.0?}");
        assert!(took.as_secs() < 30);
        report
    };
    let at = |x: f64| {
        let rows = [
            [1.0, 0.0, 0.0, x],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];
        Transform::new(rows).unwrap()
    };
    let sound = time("a ring", &[(ring(60.0), at(0.0))]);
    assert!(sound.parts[0].trouble.is_empty());
    // Nearly as many triangles as there can be.
    let large = time("a fine ring", &[(divided::<1396, 710>(60.0), at(0.0))]);
    assert!(large.parts[0].trouble.is_empty());
    // So narrow in the middle that it meets itself there.
    let tight = time("a ring that meets itself", &[(ring(15.0), at(0.0))]);
    assert!(!tight.parts[0].trouble.is_empty());
    let one = divided::<300, 150>(60.0);
    let other = one.placed(&at(30.0)).unwrap();
    let corners = [one.vertices(), other.vertices()].concat();
    let corners: Vec<_> = corners.iter().map(|corner| corner.map(f64::from)).collect();
    let moved = other.triangles().iter();
    let moved = moved.map(|t| t.map(|corner| corner + one.vertices().len() as u32));
    let triangles: Vec<_> = one.triangles().iter().copied().chain(moved).collect();
    let both = [(Mesh::new(&corners, &triangles).unwrap(), at(0.0))];
    let both = time("two rings through each other in one mesh", &both);
    assert!(!both.parts[0].trouble.crossing.is_empty());
    let linked = [(ring(60.0), at(0.0)), (ring(60.0), at(30.0))];
    let linked = time("two rings through each other", &linked);
    assert!(!linked.pairs.is_empty());
    let many: Vec<_> = (0..3)
        .map(|n| (ring(60.0), at(f64::from(n) * 200.0)))
        .collect();
    assert!(time("three rings side by side", &many).pairs.is_empty());
    // Each of these is slow in its own way: many outlines in every cut, long thin triangles, and
    // the same shape many times in one place.
    let round = |across: f64, height: f64, sides: i32| {
        Mesh::from_solid(&Solid::cylinder(height, across / 2.0, sides).unwrap()).unwrap()
    };
    let slab = Mesh::from_solid(&Solid::cuboid([200.0, 200.0, 6.0]).unwrap()).unwrap();
    let hole = |n: usize| {
        let place = [5.0 + 3.2 * (n % 60) as f64, 5.0 + 3.2 * (n / 60) as f64];
        let rows = [
            [1.0, 0.0, 0.0, place[0]],
            [0.0, 1.0, 0.0, place[1]],
            [0.0, 0.0, 1.0, -1.0],
        ];
        let tool = round(2.0, 8.0, 16).placed(&Transform::new(rows).unwrap());
        tool.unwrap().to_solid().unwrap()
    };
    let holes: Vec<_> = (0..3600).map(hole).collect();
    let holes = Solid::combine(Operation::Join, &holes).unwrap();
    let sieve = [slab.to_solid().unwrap(), holes];
    let sieve = Solid::combine(Operation::Subtract, &sieve).unwrap();
    let sieve = [(Mesh::from_solid(&sieve).unwrap(), at(0.0))];
    assert_eq!(time("a plate with 3600 holes", &sieve).pairs, []);
    let raised = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 9.0],
    ];
    let raised = Transform::new(raised).unwrap();
    let disc = [(round(150.0, 4.0, 8000), raised)];
    assert_eq!(time("a disc", &disc).parts[0].overhangs.len(), 1);
    // Cut like a cake, so all slices meet in the middle.
    const SLICES: u32 = 8000;
    let mut corners = vec![[90.0, 90.0, 5.0], [90.0, 90.0, 9.0]];
    let mut triangles = Vec::new();
    for slice in 0..SLICES {
        let turn = std::f64::consts::TAU * f64::from(slice) / f64::from(SLICES);
        let (x, y) = (90.0 + 80.0 * turn.cos(), 90.0 + 80.0 * turn.sin());
        corners.extend([[x, y, 5.0], [x, y, 9.0]]);
        let (own, next) = (2 + 2 * slice, 2 + 2 * ((slice + 1) % SLICES));
        triangles.extend([[0, next, own], [1, own + 1, next + 1]]);
        triangles.extend([[own, next, next + 1], [own, next + 1, own + 1]]);
    }
    let cake = [(Mesh::new(&corners, &triangles).unwrap(), at(0.0))];
    let report = time("a disc cut like a cake", &cake);
    assert!(report.parts[0].trouble.is_empty());
    assert_eq!(report.parts[0].overhangs.len(), 1);
    let many: Vec<_> = (0..36)
        .map(|n| (ring(60.0), at(f64::from(n) * 170.0)))
        .collect();
    assert_eq!(time("36 rings side by side", &many).pairs, []);
    let pile: Vec<_> = (0..12)
        .map(|_| (round(150.0, 4.0, 2000), at(0.0)))
        .collect();
    assert_eq!(time("a pile of discs", &pile).pairs.len(), 66);
}
