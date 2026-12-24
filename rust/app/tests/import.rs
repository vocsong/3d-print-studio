//! The real program reading model files and changing shapes in a second copy of itself.

use std::{f64::consts::TAU, fs, time::Instant};
use studio_core::{JobState, ProjectId, Store};
use studio_edit::{Blocks, Edit, How, Preview, Side};
use studio_export::{Export, export};
use studio_import::{IMPORT, Place, import, queue_import, save_import};
use studio_mesh::{Mesh, Unit};
use studio_reference::repository;
use studio_scene::{Base, Recipe, Scene};
use studio_worker::{Limits, Worker};

fn worker() -> Worker {
    Worker {
        program: env!("CARGO_BIN_EXE_vocs-3d-studio").into(),
        limits: Limits::default(),
    }
}

#[test]
fn the_app_reads_models_in_a_second_copy_of_itself() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let worker = worker();
    for name in ["solid-bounds-cylinder.step", "part-assignment.3mf"] {
        let path = repository().join("rust/reference/inputs").join(name);
        let mut file = fs::File::open(path).unwrap();
        queue_import(&store, &mut file, name, Unit::Millimetre, None, None).unwrap();
        let job = store.run_next_job(IMPORT, |job| import(&store, job, &worker), save_import);
        let job = job.unwrap().unwrap();
        assert_eq!(job.state, JobState::Completed, "{name}: {:?}", job.error);
    }
    let titles: Vec<_> = store
        .projects()
        .unwrap()
        .into_iter()
        .map(|p| p.title)
        .collect();
    assert_eq!(titles, ["part-assignment", "solid-bounds-cylinder"]);
}

#[test]
fn the_app_changes_shapes_in_a_second_copy_of_itself() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let cube = repository().join("rust/reference/inputs/cube-binary.stl");
    let mut cube = fs::File::open(cube).unwrap();
    queue_import(&store, &mut cube, "cube.stl", Unit::Millimetre, None, None).unwrap();
    let job = store.run_next_job(IMPORT, |job| import(&store, job, &worker()), save_import);
    assert_eq!(job.unwrap().unwrap().state, JobState::Completed);
    let id = store.projects().unwrap()[0].id;
    let scene = store.revision(id, 1).unwrap().scene;
    let scene: Scene<i64> = serde_json::from_value(scene).unwrap();
    let cut = Edit::Cut {
        object: scene.objects[0].id,
        point: [0.0, 0.0, 0.25],
        direction: [0.0, 0.0, 1.0],
        keep: Side::Both,
    };
    let made = Preview::make(&store, &worker(), scene, cut, || Ok(())).unwrap();
    let saved = made.save(&store, id, 1).unwrap();
    let heights: Vec<f64> = saved
        .scene
        .objects
        .iter()
        .map(|o| o.bounds.size()[2])
        .collect();
    assert_eq!(heights, [0.75, 0.25]);
}

/// A ring of `around` times `across` sides, each with two triangles.
fn ring(around: usize, across: usize) -> Vec<u8> {
    let place = |n: usize| {
        let turn = |step: usize, steps: usize| TAU * step as f64 / steps as f64;
        let (a, b) = (turn(n / across, around), turn(n % across, across));
        let out = 60.0 + 20.0 * b.cos();
        [
            128.0 + out * a.cos(),
            128.0 + out * a.sin(),
            20.0 + 20.0 * b.sin(),
        ]
    };
    let at = |i: usize, j: usize| (i % around * across + j % across) as u32;
    let triangles = (0..around * across).flat_map(|n| {
        let (i, j) = (n / across, n % across);
        let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
        [[a, b, c], [a, c, d]]
    });
    let corners: Vec<_> = (0..around * across).map(place).collect();
    let mesh = Mesh::new(&corners, &triangles.collect::<Vec<_>>()).unwrap();
    mesh.to_stl()
}

#[test]
#[ignore = "measures speed, so run it on its own, with --release"]
fn a_large_model_changes_quickly() {
    // As many triangles as the spec's test model, and nearly as many as there can be.
    changes_quickly(&ring(402, 201), 5.0);
    changes_quickly(&ring(1396, 710), 30.0);
}

/// None of the changes may take longer than `most` seconds.
fn changes_quickly(ring: &[u8], most: f64) {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let worker = worker();
    queue_import(
        &store,
        &mut &ring[..],
        "ring.stl",
        Unit::Millimetre,
        None,
        None,
    )
    .unwrap();
    let started = Instant::now();
    let job = store.run_next_job(IMPORT, |job| import(&store, job, &worker), save_import);
    assert_eq!(job.unwrap().unwrap().state, JobState::Completed);
    println!("importing: {:.0?}", started.elapsed());
    let id = store.projects().unwrap()[0].id;
    let scene = |id: ProjectId| -> Scene<i64> {
        let now = store.project(id).unwrap().current_revision;
        serde_json::from_value(store.revision(id, now).unwrap().scene).unwrap()
    };
    let plate = scene(id).plates[0].id.clone();
    let block = Edit::Create {
        recipe: Recipe::new(Base::all()[0]),
        name: None,
        // Half in the ring and half out.
        at: [178.0, 118.0, 30.0],
        plate,
    };
    let started = Instant::now();
    let block = Preview::make(&store, &worker, scene(id), block, || Ok(())).unwrap();
    println!("a new block: {:.0?}", started.elapsed());
    block.save(&store, id, 1).unwrap();
    let object = 1;
    let up = [0.0, 0.0, 1.0];
    for (name, edit) in [
        (
            "cutting in two",
            Edit::Cut {
                object,
                point: [0.0, 0.0, 21.3],
                direction: up,
                keep: Side::Both,
            },
        ),
        (
            "drilling",
            Edit::Drill {
                object,
                start: [188.0, 128.0, 41.0],
                direction: [0.0, 0.0, -1.0],
                diameter: 5.0,
                depth: 50.0,
            },
        ),
        (
            "joining",
            Edit::Combine {
                how: How::Join,
                objects: vec![object, 2],
                keep_tools: false,
            },
        ),
        (
            "adding text",
            Edit::AddText {
                text: "STUDIO".to_owned(),
                put: Blocks {
                    onto: Some(object),
                    sink: false,
                    at: [175.0, 125.0, 39.0],
                    size: 0.8,
                    depth: 2.0,
                    name: None,
                    plate: None,
                },
            },
        ),
        (
            "repairing",
            Edit::Repair {
                object,
                fix_normals: true,
                fill_small_holes: true,
                smallest_piece: 1,
            },
        ),
        (
            "simplifying",
            Edit::Simplify {
                object,
                tolerance: 0.02,
            },
        ),
    ] {
        let started = Instant::now();
        let made = Preview::make(&store, &worker, scene(id), edit, || Ok(()));
        let took = started.elapsed();
        let triangles: usize = made
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .scene
            .objects
            .iter()
            .map(|object| object.report.triangles)
            .sum();
        println!("{name}: {took:.0?}, {triangles} triangles in all");
        assert!(took.as_secs_f64() < most, "{name} took {took:?}");
    }
    let place = folder.path().join("export");
    for what in [
        Export::ThreeMf { plate: None },
        Export::Stl {
            objects: vec![object],
        },
        Export::Glb {
            objects: vec![object],
        },
    ] {
        let path = place.with_extension(what.ending());
        let (ending, started) = (what.ending(), Instant::now());
        export(&store, &worker, scene(id), what, &path, || Ok(())).unwrap();
        let took = started.elapsed();
        let size = std::fs::metadata(&path).unwrap().len() as f64 / 1e6;
        println!("exporting {ending}: {took:.0?}, {size:.1} MB");
        assert!(took.as_secs_f64() < most);
        // What was written can be read again.
        let (name, started) = (format!("ring.{ending}"), Instant::now());
        let mut file = fs::File::open(&path).unwrap();
        queue_import(&store, &mut file, &name, Unit::Millimetre, None, None).unwrap();
        let job = store.run_next_job(IMPORT, |job| import(&store, job, &worker), save_import);
        let job = job.unwrap().unwrap();
        println!("reading it again: {:.0?}", started.elapsed());
        assert_eq!(job.state, JobState::Completed, "{:?}", job.error);
    }
}

/// What Studio writes, it can read again, also from the largest project there can be.
#[test]
#[ignore = "measures speed, so run it on its own, with --release"]
fn a_project_with_two_of_the_largest_parts_goes_out_and_in() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let worker = worker();
    let read = |file: &mut dyn std::io::Read, name: &str, into: Option<Place>| {
        let started = Instant::now();
        queue_import(&store, file, name, Unit::Millimetre, into, None).unwrap();
        let job = store.run_next_job(IMPORT, |job| import(&store, job, &worker), save_import);
        let job = job.unwrap().unwrap();
        println!("reading {name}: {:.0?}", started.elapsed());
        assert_eq!(job.state, JobState::Completed, "{:?}", job.error);
        let id = ProjectId(job.result.unwrap()["project"].as_i64().unwrap());
        let now = store.project(id).unwrap().current_revision;
        let scene = store.revision(id, now).unwrap().scene;
        (id, serde_json::from_value::<Scene<i64>>(scene).unwrap())
    };
    let triangles = |scene: &Scene<i64>| -> Vec<usize> {
        let objects = scene.objects.iter();
        objects.map(|object| object.report.triangles).collect()
    };
    let (id, first) = read(&mut &ring(1396, 710)[..], "one.stl", None);
    let place = Place {
        project: id.0,
        plate: first.plates[0].id.clone(),
    };
    let (_, both) = read(&mut &ring(1394, 712)[..], "two.stl", Some(place));
    assert_eq!(triangles(&both), [1_982_320, 1_985_056]);
    let objects = both.objects.iter().map(|object| object.id).collect();
    for what in [Export::ThreeMf { plate: None }, Export::Glb { objects }] {
        let name = format!("both.{}", what.ending());
        let (path, started) = (folder.path().join(&name), Instant::now());
        export(&store, &worker, both.clone(), what, &path, || Ok(())).unwrap();
        println!("writing {name}: {:.0?}", started.elapsed());
        let (_, again) = read(&mut fs::File::open(&path).unwrap(), &name, None);
        assert_eq!(triangles(&again), triangles(&both));
    }
}
