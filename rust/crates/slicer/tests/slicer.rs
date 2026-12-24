//! Slicing with the real Bambu Studio, if it's here. Run these with `--ignored`.

use serde_json::json;
use std::{collections::BTreeMap, fs};
use studio_core::{AssetId, JobState, ProjectId, Store};
use studio_mesh::{Mesh, Role, Transform};
use studio_scene::{Base, LostPaint, Object, Recipe, Scene};
use studio_slicer::{
    Brim, Engine, Facts, Opened, SLICE, Slice, SliceRequest, open_slice, queue_slice, save_slice,
    slice, slice_result,
};
use studio_worker::{Limits, Worker};

#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn the_installed_slicer_is_the_one_that_was_checked() {
    let engine = Engine::find(None).unwrap();
    assert_eq!(engine.version, "02.09.01.70");
    // What the Python version says about the same files.
    let expected = [
        (
            "bambu-p2s-04-pla-standard",
            "95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a",
            [220.0, 220.0],
            55.0,
            0.98,
        ),
        (
            "bambu-p2s-04-petg-standard",
            "c457833260c5938deb874496bba1945d70dd010cc284d5bb86dbb9bf3b6458ad",
            [230.0, 245.0],
            70.0,
            0.95,
        ),
    ];
    assert_eq!(engine.profiles.len(), expected.len());
    for (id, hash, nozzle, bed, ratio) in expected {
        let profile = engine.profile(id).unwrap();
        assert_eq!(profile.hash, hash);
        assert_eq!(profile.sources.len(), 18);
        let facts = Facts {
            first_layer: Some(0.2),
            walls: Some(2),
            infill: Some(15.0),
            infill_pattern: Some("grid".to_owned()),
            supports: Some(false),
            brim: None::<Brim>,
            line: Some(0.42),
            first_layer_speed: Some([50.0, 50.0]),
            outer_wall_speed: Some([200.0, 500.0]),
            flow_limit: Some([21.0, 40.0]),
            nozzle: nozzle.map(Some),
            bed: [Some(bed); 2],
            flow_ratio: Some(ratio),
        };
        assert_eq!(profile.facts, facts);
    }
}

/// A library with one project, and what's needed to slice it.
struct Library {
    store: Store,
    worker: Worker,
    folder: tempfile::TempDir,
}

impl Library {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        Self {
            store: Store::open(folder.path()).unwrap(),
            worker: Worker {
                program: env!("CARGO_BIN_EXE_slicer-worker-for-tests").into(),
                limits: Limits::default(),
            },
            folder,
        }
    }

    /// A project with these parts, all with the first filament.
    fn project(&self, parts: Vec<(&str, Mesh, Transform)>, material: &str) -> ProjectId {
        let mut scene = Scene::<i64>::blank();
        scene.filaments[0].material = material.to_owned();
        for (id, (name, mesh, place)) in (1..).zip(parts) {
            let mut bytes = &mesh.to_stl()[..];
            let staged = self.store.stage(&mut bytes, "part.stl", "mesh").unwrap();
            let file = self.store.save(|changes| changes.add_asset(&staged));
            let mut part = part(id, name, &mesh, place);
            part.mesh = file.unwrap().0;
            part.filament = Some(scene.filaments[0].id);
            scene.plates[0].objects.push(id);
            scene.objects.push(part);
        }
        scene.check().unwrap();
        let scene = serde_json::to_value(scene).unwrap();
        let made = |changes: &studio_core::Changes<'_>| {
            changes.create_project("Test", &scene, &json!({ "operation": "test" }))
        };
        self.store.save(made).unwrap()
    }

    fn request(&self, project: ProjectId, material: &str) -> SliceRequest {
        let engine = Engine::find(None).unwrap();
        let mut profiles = engine.profiles.iter();
        let profile = profiles.find(|p| p.material == material).unwrap();
        SliceRequest {
            project: project.0,
            revision: 1,
            plate: "1".to_owned(),
            profile: profile.id.clone(),
            hash: profile.hash.clone(),
            accepted: false,
            name: "Test, Plate 1".to_owned(),
        }
    }

    fn slice(&self, request: &SliceRequest) -> Result<(Slice<i64>, Vec<u8>), String> {
        let id = queue_slice(&self.store, request).unwrap();
        let work = |job: &studio_core::RunningJob<'_>| slice(&self.store, job, &self.worker, None);
        let job = self
            .store
            .run_next_job(SLICE, work, save_slice)
            .unwrap()
            .unwrap();
        assert_eq!(job.id, id);
        // Nothing stays behind, whether it worked or not.
        let left = fs::read_dir(self.folder.path().join("work")).unwrap();
        assert_eq!(left.count(), 0);
        if job.state != JobState::Completed {
            return Err(job.error.unwrap_or_else(|| format!("{:?}", job.state)));
        }
        let slice = slice_result(&job).unwrap();
        let file = self.store.read_asset(AssetId(slice.file)).unwrap();
        Ok((slice, file))
    }
}

fn part(id: u32, name: &str, mesh: &Mesh, place: Transform) -> Object<i64> {
    Object {
        id,
        name: name.to_owned(),
        transform: place,
        mesh: 0,
        solid: None,
        report: mesh.report(),
        bounds: mesh.placed_bounds(&place).unwrap(),
        role: Role::Model,
        printable: true,
        filament: None,
        colour: None,
        face_filaments: BTreeMap::new(),
        support_paint: BTreeMap::new(),
        seam_paint: BTreeMap::new(),
        corner_colours: BTreeMap::new(),
        vendor_paint: BTreeMap::new(),
        vendor_role: None,
        lost_paint: LostPaint::default(),
        size_unknown: false,
        recipe: None,
        texture: None,
        group: None,
        import: None,
        source: None,
    }
}

fn cube(size: f64) -> Mesh {
    let shape = Base::Block {
        width: size,
        depth: size,
        height: size,
    };
    studio_edit::build(&Recipe::new(shape)).unwrap()
}

/// Turned and stretched by the first two numbers of each row, as seen from above, then moved.
fn at(rows: [[f64; 2]; 2], [x, y, z]: [f64; 3]) -> Transform {
    let [[a, b], [c, d]] = rows;
    let rows = [[a, b, 0.0, x], [c, d, 0.0, y], [0.0, 0.0, 1.0, z]];
    Transform::new(rows).unwrap()
}

const STRAIGHT: [[f64; 2]; 2] = [[1.0, 0.0], [0.0, 1.0]];

fn near(got: f64, want: f64, room: f64) {
    assert!((got - want).abs() <= room, "got {got}, want {want}");
}

/// The same cube as in the Python version's own test, with the same numbers coming out.
#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn a_cube_is_sliced_as_in_python() {
    let library = Library::new();
    for (material, seconds, grams, moves) in [
        ("PLA", 953.9655151367188, 3.625485897064209, 7842),
        ("PETG", 1526.564697265625, 3.5702879428863525, 14556),
    ] {
        let place = at(STRAIGHT, [118.0, 118.0, 0.0]);
        let project = library.project(vec![("Cube", cube(20.0), place)], material);
        let request = library.request(project, material);
        let (slice, file) = library.slice(&request).unwrap();
        let summary = &slice.summary;
        near(summary.seconds, seconds, 2.0);
        near(summary.grams, grams, 0.01);
        assert_eq!((summary.layers, summary.parts), (100, 1));
        for axis in 0..3 {
            near(summary.bounds.min[axis], [118.0, 118.0, 0.0][axis], 1e-3);
            near(summary.bounds.max[axis], [138.0, 138.0, 20.0][axis], 1e-3);
        }
        assert_eq!(
            (&slice.profile.hash, &slice.version[..]),
            (&request.hash, "02.09.01.70")
        );
        assert_eq!(
            slice.notes,
            ["default_colour", "tool_put_away", "unused_support_kind"]
        );
        let Opened { path, parts } = open_slice(&file).unwrap();
        println!("{material}: {} moves, {summary:?}", path.segments);
        assert!(parts.values().eq(["Cube"]));
        near(path.segments as f64, f64::from(moves), 200.0);
        assert_eq!(path.layers.len(), 100);
        assert_eq!(path.layers[99].z, 20.0);
        // The slicer says how wide and how thick its lines are.
        for kind in path.kinds.iter().filter(|kind| kind.filament.is_some()) {
            let usual = (0.35..0.55).contains(&kind.width) && [0.2, 0.4].contains(&kind.height);
            assert!(usual || (kind.height - 0.2).abs() < 1e-5, "{kind:?}");
        }
        assert_eq!(path.layers_with("Bottom surface"), [[0, 0]]);
        assert_eq!(path.layers_with("Top surface"), [[99, 99]]);
        assert_eq!(path.layers_with("Outer wall"), [[0, 99]]);
        let air = path.in_the_air(|| Ok::<_, ()>(())).unwrap();
        assert_eq!((air.layers.len(), air.unclear.len()), (0, 0));
    }
}

/// A ring with nearly as many triangles as a plate can have.
fn fine_ring() -> Mesh {
    const AROUND: usize = 998;
    const ACROSS: usize = 500;
    let corner = |n: usize| {
        let turn = |step: usize, steps: usize| std::f64::consts::TAU * step as f64 / steps as f64;
        let (a, b) = (turn(n / ACROSS, AROUND), turn(n % ACROSS, ACROSS));
        let out = 30.0 + 10.0 * b.cos();
        [out * a.cos(), out * a.sin(), 10.0 + 10.0 * b.sin()]
    };
    let at = |i: usize, j: usize| (i % AROUND * ACROSS + j % ACROSS) as u32;
    let triangles = (0..AROUND * ACROSS).flat_map(|n| {
        let (i, j) = (n / ACROSS, n % ACROSS);
        let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
        [[a, b, c], [a, c, d]]
    });
    let corners: Vec<_> = (0..AROUND * ACROSS).map(corner).collect();
    Mesh::new(&corners, &triangles.collect::<Vec<_>>()).unwrap()
}

#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn the_most_detailed_plate_is_sliced() {
    let ring = fine_ring();
    assert_eq!(ring.triangles().len(), 998_000);
    let library = Library::new();
    let place = at(STRAIGHT, [128.0, 128.0, 0.0]);
    let project = library.project(vec![("Ring", ring, place)], "PLA");
    let started = std::time::Instant::now();
    let sliced = library.slice(&library.request(project, "PLA"));
    println!("slicing took {:.0?}", started.elapsed());
    let (slice, file) = sliced.unwrap();
    println!("{:?}", slice.summary);
    assert_eq!((slice.summary.layers, slice.summary.parts), (100, 1));
    // 2 × π² × 30 × 10² mm³ is 59 cm³, and most of its inside is empty.
    assert!((15.0..60.0).contains(&slice.summary.grams));
    assert_eq!(open_slice(&file).unwrap().path.layers.len(), 100);
}

#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn several_parts_are_sliced_where_they_are() {
    let library = Library::new();
    let (sin, cos) = 0.5f64.sin_cos();
    let parts = vec![
        (
            "One \"quoted\" & <odd>",
            cube(10.0),
            at(STRAIGHT, [0.0, 0.0, 0.0]),
        ),
        (
            "立方体",
            cube(12.0),
            at([[cos, -sin], [sin, cos]], [100.0, 60.0, 0.0]),
        ),
        // Mirrored and stretched, right at the edge.
        (
            "Mirrored",
            cube(10.0),
            at([[-2.0, 0.0], [0.0, 1.0]], [256.0, 246.0, 0.0]),
        ),
    ];
    let project = library.project(parts, "PLA");
    let mut request = library.request(project, "PLA");
    let (slice, file) = library.slice(&request).unwrap();
    assert_eq!((slice.summary.parts, slice.summary.layers), (3, 60));
    near(slice.summary.bounds.max[0], 256.0, 1e-3);
    let opened = open_slice(&file).unwrap();
    let path = &opened.path;
    assert_eq!(path.objects.len(), 3);
    let mut ends = BTreeMap::new();
    for segment in &path.layers[0].segments {
        let kind = path.kind(segment);
        if kind.filament.is_some() {
            let end: &mut f32 = ends.entry(kind.object.unwrap()).or_default();
            *end = end.max(segment.to[0]);
        }
    }
    let ends: BTreeMap<_, _> = ends
        .iter()
        .map(|(number, end)| (&opened.parts[number][..], end.round()))
        .collect();
    let expected = [
        ("Mirrored", 256.0),
        ("One \"quoted\" & <odd>", 10.0),
        ("立方体", 110.0),
    ];
    assert_eq!(ends, BTreeMap::from(expected));

    // Whatever changes in the file, it never shows other moves. The library notices any change.
    let mut refused = 0;
    for place in (0..file.len()).step_by(file.len() / 60) {
        let mut changed = file.clone();
        changed[place] ^= 0x20;
        match open_slice(&changed) {
            Err(_) => refused += 1,
            Ok(other) => assert_eq!(other, opened, "at {place}"),
        }
    }
    assert!(refused > 30, "{refused}");

    // Settings that somebody didn't look at aren't used.
    request.hash = "0".repeat(64);
    let refused = library.slice(&request).unwrap_err();
    assert!(refused.starts_with("The settings changed"), "{refused}");
}

#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn what_cannot_be_sliced_says_why() {
    let library = Library::new();
    let mut thin = cube(10.0);
    thin = thin
        .placed(
            &Transform::new([
                [1.0, 0.0, 0.0, 9.0],
                [0.0, 1.0, 0.0, 9.0],
                [0.0, 0.0, 0.002, 0.0],
            ])
            .unwrap(),
        )
        .unwrap();
    let project = library.project(vec![("Foil", thin, Transform::IDENTITY)], "PLA");
    let refused = library.slice(&library.request(project, "PLA")).unwrap_err();
    println!("{refused}");
    assert!(
        refused.starts_with("Bambu Studio couldn't slice this."),
        "{refused}"
    );

    let beside = vec![("Beside", cube(10.0), at(STRAIGHT, [250.0, 0.0, 0.0]))];
    let project = library.project(beside, "PLA");
    let refused = library.slice(&library.request(project, "PLA")).unwrap_err();
    assert_eq!(refused, "Beside isn't completely over the bed. Move it.");
}

#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn a_slice_can_be_cancelled() {
    let library = Library::new();
    // Enough work to be in the middle of it.
    let parts = (0..5).flat_map(|x| (0..5).map(move |y| (f64::from(x), f64::from(y))));
    let parts = parts.map(|(x, y)| {
        let place = at(STRAIGHT, [2.0 + 50.0 * x, 2.0 + 50.0 * y, 0.0]);
        ("Block", cube(45.0), place)
    });
    let project = library.project(parts.collect(), "PLA");
    let id = queue_slice(&library.store, &library.request(project, "PLA")).unwrap();
    let started = std::time::Instant::now();
    let job = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            library.store.cancel_job(id).unwrap();
        });
        let work =
            |job: &studio_core::RunningJob<'_>| slice(&library.store, job, &library.worker, None);
        library
            .store
            .run_next_job(SLICE, work, save_slice)
            .unwrap()
            .unwrap()
    });
    assert_eq!(job.state, JobState::Cancelled);
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    let left = fs::read_dir(library.folder.path().join("work")).unwrap();
    assert_eq!(left.count(), 0);
}
