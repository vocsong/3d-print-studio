use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use studio_cad::Solid;
use studio_core::{AssetId, Error, Job, JobState, ProjectId, Store};
use studio_import::{IMPORT, Place, import, queue_import, save_import};
use studio_mesh::{Mesh, Role, Source, Status, Transform, Unit};
use studio_reference::{Answer, cases, differences, repository};
use studio_scene::{Object, Origin, Scene};
use studio_worker::{Limits, WORKER_FLAG, Worker};

fn worker() -> Worker {
    Worker {
        program: env!("CARGO_BIN_EXE_import-worker-for-tests").into(),
        limits: Limits::default(),
    }
}

/// Runs the waiting job.
fn run(store: &Store, worker: &Worker) -> Job {
    let job = store.run_next_job(IMPORT, |job| import(store, job, worker), save_import);
    job.unwrap().expect("a job was waiting")
}

fn import_bytes(store: &Store, bytes: &[u8], name: &str, unit: Unit) -> Job {
    queue_import(store, &mut &*bytes, name, unit, None, None).unwrap();
    run(store, &worker())
}

fn scene_of(store: &Store, job: &Job) -> Scene<i64> {
    let project = ProjectId(job.result.as_ref().unwrap()["project"].as_i64().unwrap());
    let scene = store.revision(project, 1).unwrap().scene;
    let scene: Scene<i64> = serde_json::from_value(scene).unwrap();
    scene.check().unwrap();
    scene
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn matrix(transform: &Transform) -> Value {
    let rows = transform.rows().iter().flatten().copied();
    rows.chain([0.0, 0.0, 0.0, 1.0]).collect()
}

fn by_face<T>(faces: &BTreeMap<u32, T>, value: impl Fn(&T) -> Value) -> Value {
    let faces = faces
        .iter()
        .map(|(face, painted)| (format!("f:{face}"), value(painted)));
    faces.collect::<Map<_, _>>().into()
}

/// An object in the form Python saves it, after reading all its files back.
fn describe_object(store: &Store, object: &Object<i64>, filament: &dyn Fn(u32) -> Value) -> Value {
    let read = |file: i64| store.read_asset(AssetId(file)).unwrap();
    let mesh = Mesh::from_stl(&read(object.mesh), Unit::Millimetre).unwrap();
    assert_eq!(mesh.report(), object.report, "the saved mesh is the same");
    let report = object.report;
    let bounds = object.bounds;
    let mut found = json!({
        "name": object.name,
        "matrix": matrix(&object.transform),
        "dimensions": bounds.size(),
        "bounds": [bounds.min, bounds.max],
        "geometryReport": {
            "triangles": report.triangles,
            "vertices": report.vertices,
            "components": report.components,
            "degenerateFaces": report.degenerate,
            "boundaryEdges": report.boundary_edges,
            "nonManifoldEdges": report.non_manifold_edges,
            "watertight": report.watertight,
            "windingConsistent": report.winding_consistent,
            "volumeMm3": report.volume,
        },
    });
    let mut stored = vec!["mesh", "preview"];
    if let Some(solid) = object.solid {
        let solids = Solid::from_brep(&read(solid)).unwrap();
        found["kind"] = "imported_solid".into();
        found["solid"] = json!({
            "valid": true,
            "solids": solids.len(),
            "faces": solids[0].faces().len(),
            "volumeMm3": solids[0].volume(),
        });
        stored.push("solid");
    } else {
        found["kind"] = "mesh".into();
        // Curved solids may be split into other triangles by another version of the CAD library.
        let corners = mesh.corners().flatten().flatten();
        let bytes: Vec<u8> = corners.flat_map(f32::to_le_bytes).collect();
        found["triangles"] = bytes.len().into();
    }
    if let Some(texture) = &object.texture {
        assert!(read(texture.image).starts_with(b"\x89PNG"));
        assert_eq!(read(texture.corners).len(), report.triangles * 24);
        stored.push("texture");
    }
    found["storedFiles"] = json!(stored);
    if let Some(id) = object.filament {
        found["filamentId"] = filament(id);
    }
    if let Some(colour) = &object.colour {
        found["displayColor"] = format!("#{}", hex(colour)).into();
    }
    if let Some(role) = &object.vendor_role {
        found["vendorPartRole"] = role.clone().into();
    }
    let mut paint = Map::new();
    if !object.face_filaments.is_empty() {
        let layer = by_face(&object.face_filaments, |id| filament(*id));
        paint.insert("faceFilaments".into(), layer);
    }
    if !object.corner_colours.is_empty() {
        let layer = by_face(&object.corner_colours, |corners| {
            corners.iter().map(|c| format!("#{}", hex(c))).collect()
        });
        paint.insert("displayColors".into(), layer);
    }
    if !object.vendor_paint.is_empty() {
        let layer = by_face(&object.vendor_paint, |paint| json!(paint));
        paint.insert("vendor".into(), layer);
    }
    if !paint.is_empty() {
        found["annotations"] = paint.into();
    }
    match &object.source {
        None => {}
        Some(Source::Gltf { node, part }) => {
            found["sourceNode"] = (*node).into();
            found["sourcePrimitive"] = (*part).into();
        }
        Some(Source::ThreeMf(_)) => {
            found["printable"] = object.printable.into();
            found["objectType"] = match object.role {
                Role::Model => "model",
                Role::Support => "support",
                Role::SolidSupport => "solidsupport",
                Role::Surface => "surface",
                Role::Other => "other",
            }
            .into();
        }
    }
    found
}

/// Python's answer without IDs it makes from file contents, checks it doesn't run, and details
/// that the mesh crate's own tests already compare.
fn simplify(scene: &Value) -> Value {
    let mut objects = scene["objects"].clone();
    let mut positions = BTreeMap::new();
    for (position, object) in objects.as_array_mut().unwrap().iter_mut().enumerate() {
        let object = object.as_object_mut().unwrap();
        let id = object.remove("objectId").unwrap();
        positions.insert(id.as_str().unwrap().to_owned(), position + 1);
        for detail in ["partId", "assembly"] {
            object.remove(detail);
        }
        if object.remove("trianglesSha256").is_some() {
            let triangles = object["geometryReport"]["triangles"].as_u64().unwrap();
            object.insert("triangles".into(), (triangles * 36).into());
        }
        let report = object["geometryReport"].as_object_mut().unwrap();
        report.retain(|_, value| value != "notTested");
    }
    let plates = scene["plates"].as_array().unwrap().iter().map(|plate| {
        let ids = plate["objectIds"].as_array().unwrap().iter();
        let ids: Vec<_> = ids.map(|id| positions[id.as_str().unwrap()]).collect();
        json!({"id": plate["id"], "name": plate.get("name"), "objects": ids})
    });
    let about = &scene["preservation"];
    let findings = about["features"].as_array().unwrap().iter();
    json!({
        "objects": objects,
        "plates": plates.collect::<Vec<_>>(),
        "filaments": scene["filaments"],
        "fileName": about["originalFilename"],
        "unit": about["sourceUnits"],
        "settings": scene.get("importedSettings").cloned().unwrap_or(json!({})),
        "unread": about.get("originalOnlyParts").cloned().unwrap_or(json!([])),
        "findings": findings.map(|f| json!([f["feature"], f["status"]])).collect::<Vec<_>>(),
    })
}

fn describe(store: &Store, scene: &Scene<i64>, python_filaments: &Value) -> Value {
    // Python's filament names come from the file's contents, but their order is the same.
    let name = |id: u32| python_filaments[id as usize - 1]["id"].clone();
    let objects = scene.objects.iter();
    let filaments = scene.filaments.iter().map(|filament| {
        let mut found = json!({
            "id": name(filament.id),
            "material": filament.material,
            "color": format!("#{}", hex(&filament.colour[..3])),
        });
        if filament.colour[3] != 255 {
            found["opacity"] = filament.colour[3].into();
        }
        if let Some(name) = &filament.name {
            found["name"] = name.clone().into();
        }
        found
    });
    let [import] = &scene.imports[..] else {
        panic!("one file was imported");
    };
    let original = store.asset(AssetId(import.file.unwrap())).unwrap();
    assert_eq!(
        (original.kind.as_str(), &original.filename),
        ("original", &import.file_name)
    );
    let findings = import.findings.iter().map(|finding| {
        let status = match finding.status {
            Status::Retained => "retained",
            Status::Transformed => "transformed",
            Status::Unsupported => "unsupported",
        };
        json!([finding.feature, status])
    });
    json!({
        "objects": objects.map(|object| describe_object(store, object, &name)).collect::<Vec<_>>(),
        "plates": scene.plates,
        "filaments": filaments.collect::<Vec<_>>(),
        "fileName": import.file_name,
        "unit": import.unit,
        "settings": import.settings,
        "unread": import.unread_parts,
        "findings": findings.collect::<Vec<_>>(),
    })
}

#[test]
fn every_recorded_model_imports_as_in_python() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let (mut made, mut refused) = (0, 0);
    for case in cases().unwrap() {
        let unit = match case.units.as_str() {
            "inch" => Unit::Inch,
            _ => Unit::Millimetre,
        };
        let bytes = fs::read(&case.path).unwrap();
        let before = store.projects().unwrap().len();
        // An empty file is refused before there's a job.
        if bytes.is_empty() {
            let queued = queue_import(&store, &mut &*bytes, &case.name, unit, None, None);
            assert!(matches!(queued, Err(Error::EmptyFile)));
            refused += 1;
            continue;
        }
        let job = import_bytes(&store, &bytes, &case.name, unit);
        match case.answer {
            Answer::Refused(reason) => {
                assert_eq!(job.state, JobState::Failed, "{}: {reason}", case.name);
                let message = job.error.unwrap();
                assert!(!message.contains("stopped"), "{}: {message}", case.name);
                assert_eq!(store.projects().unwrap().len(), before);
                refused += 1;
            }
            Answer::Scene(python) => {
                assert_eq!(job.state, JobState::Completed, "{}: {job:?}", case.name);
                let mut scene = scene_of(&store, &job);
                if python["filaments"].as_array().is_some_and(Vec::is_empty) {
                    // Here every new project starts with one.
                    let first = std::mem::take(&mut scene.filaments);
                    assert_eq!(first, Scene::<i64>::blank().filaments);
                }
                let actual = describe(&store, &scene, &python["filaments"]);
                let found = differences(&simplify(&python), &actual, 1e-9);
                assert_eq!(found, [""; 0], "{}", case.name);
                made += 1;
            }
        }
    }
    assert_eq!((made, refused), (34, 21));
}

const TRIANGLE: &str = "solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\n\
    vertex 0 1 0\nendloop\nendfacet\nendsolid a\n";

#[test]
fn a_worker_that_fails_saves_nothing_and_the_next_import_still_works() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let mut impatient = worker();
    impatient.limits.time = Duration::from_millis(300);
    let missing = Worker {
        program: folder.path().join("missing"),
        ..worker()
    };
    for (input, worker, message) in [
        ("crash", worker(), "stopped before it finished"),
        ("reply nonsense", worker(), "stopped before it finished"),
        ("reply is a folder", worker(), "stopped before it finished"),
        #[cfg(unix)]
        ("reply is a pipe", worker(), "stopped before it finished"),
        ("hang", impatient, "took too long"),
        ("eat memory", worker(), "too much memory"),
        ("anything", missing, "couldn't be used"),
    ] {
        queue_import(
            &store,
            &mut input.as_bytes(),
            "a.stl",
            Unit::Millimetre,
            None,
            None,
        )
        .unwrap();
        let started = Instant::now();
        let job = run(&store, &worker);
        assert_eq!(job.state, JobState::Failed, "{input}");
        let error = job.error.unwrap();
        assert!(error.contains(message), "{input}: {error}");
        assert!(started.elapsed() < Duration::from_secs(20), "{input}");
        assert_eq!(store.projects().unwrap(), []);
    }
    let job = import_bytes(&store, TRIANGLE.as_bytes(), "My part.v2.stl", Unit::Inch);
    assert_eq!(job.state, JobState::Completed);
    let scene = scene_of(&store, &job);
    assert_eq!(store.projects().unwrap()[0].title, "My part.v2");
    assert_eq!(scene.objects[0].name, "My part.v2");
    assert_eq!(scene.objects[0].bounds.size()[0] as f32, 25.4);
    // An object keeps a longer name than a project does, as in Python.
    let long = "n".repeat(130);
    let job = import_bytes(
        &store,
        TRIANGLE.as_bytes(),
        &format!("{long}.stl"),
        Unit::Metre,
    );
    assert_eq!(scene_of(&store, &job).objects[0].name, long);
    assert_eq!(store.projects().unwrap()[0].title, long[..120]);
    // The work folder is gone, whatever happened.
    assert_eq!(fs::read_dir(folder.path().join("work")).unwrap().count(), 0);
}

#[test]
fn cancelling_stops_the_worker_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let id = queue_import(
        &store,
        &mut &b"hang"[..],
        "a.stl",
        Unit::Millimetre,
        None,
        None,
    )
    .unwrap();
    let work = folder.path().join("work").join(id.0.to_string());
    thread::scope(|scope| {
        let running = scope.spawn(|| run(&store, &worker()));
        let started = Instant::now();
        while !work.join("hanging").exists() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "it never started"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let cancelled = Instant::now();
        store.cancel_job(id).unwrap();
        assert_eq!(running.join().unwrap().state, JobState::Cancelled);
        assert!(cancelled.elapsed() < Duration::from_secs(5));
    });
    // Windows can't delete a folder that a running program is in.
    assert!(!work.exists());
}

#[test]
fn a_worker_stops_when_the_app_is_gone() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("input"), "hang").unwrap();
    let mut worker = Command::new(worker().program)
        .arg(WORKER_FLAG)
        .arg(folder.path())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !folder.path().join("hanging").exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "it never started"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(worker.try_wait().unwrap().is_none());
    // The system closes this when the app ends, even if it crashes.
    drop(worker.stdin.take());
    let closed = Instant::now();
    while worker.try_wait().unwrap().is_none() {
        assert!(
            closed.elapsed() < Duration::from_secs(10),
            "it kept running"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// As if a hostile file had taken over the worker.
#[test]
fn answers_that_point_elsewhere_or_make_no_sense_are_refused() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let job = import_bytes(&store, TRIANGLE.as_bytes(), "a.stl", Unit::Millimetre);
    let mut good = serde_json::to_value(scene_of(&store, &job)).unwrap();
    // A worker can't know this.
    good["imports"][0]["file"] = Value::Null;
    let hash = "0".repeat(64);
    let named = |name: &str| {
        let mut scene = good.clone();
        scene["objects"][0]["mesh"] = name.into();
        scene
    };
    let mut on_no_plate = named(&format!("{hash}.stl"));
    on_no_plate["plates"][0]["objects"] = json!([]);
    for scene in [
        named("../input"),
        named("../../../studio.sqlite3"),
        named(&format!("{hash}.exe")),
        named(&format!("{hash}.stl/../../input")),
        named(&format!("{hash}.stl")),
        named(folder.path().join("studio.sqlite3").to_str().unwrap()),
        on_no_plate,
    ] {
        let input = format!("reply {}", json!({ "Made": scene }));
        let job = import_bytes(&store, input.as_bytes(), "a.stl", Unit::Millimetre);
        assert_eq!(job.state, JobState::Failed, "{scene}");
        assert_eq!(store.projects().unwrap().len(), 1);
    }

    // Too much in total, or read through a link that replaced the folder.
    let part = |digit: &str| format!("{}.stl", digit.repeat(64));
    let mut three = named(&part("a"));
    three["objects"][0]["solid"] = part("b").into();
    three["objects"][0]["texture"] =
        json!({"image": part("c"), "corners": part("c"), "sampler": {}});
    // The files are fine, but they aren't what it says they are.
    let mut larger = named(&part("a"));
    larger["objects"][0]["bounds"]["max"] = json!([99.0, 99.0, 99.0]);
    let kind = named(&format!("{}.uv", "a".repeat(64)));
    for scene in [larger, kind] {
        let input = format!("honest files {}", json!({ "Made": scene }));
        let job = import_bytes(&store, input.as_bytes(), "a.stl", Unit::Millimetre);
        let error = job.error.unwrap();
        assert!(error.contains("doesn't make sense"), "{error}");
        assert_eq!(store.projects().unwrap().len(), 1);
    }
    let input = format!("honest files {}", json!({ "Made": named(&part("a")) }));
    let job = import_bytes(&store, input.as_bytes(), "a.stl", Unit::Millimetre);
    assert_eq!(job.state, JobState::Completed, "{:?}", job.error);

    for (kind, scene) in [("large", three), ("linked", named(&part("a")))] {
        let input = format!("{kind} reply {}", json!({ "Made": scene }));
        let job = import_bytes(&store, input.as_bytes(), "a.stl", Unit::Millimetre);
        let error = job.error.unwrap();
        assert!(error.contains("doesn't make sense"), "{kind}: {error}");
        assert_eq!(store.projects().unwrap().len(), 2);
    }
}

#[test]
fn only_known_kinds_and_sizes_are_queued() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    for name in ["a.gcode", "a", ".stl", "a.stl.exe", ""] {
        let queued = queue_import(&store, &mut &b"x"[..], name, Unit::Millimetre, None, None);
        assert!(matches!(queued, Err(Error::Job(_))), "{name}");
    }
    let limit = studio_cad::MAX_FILE_BYTES;
    let bytes = vec![b' '; limit + 1];
    let queue = |size: usize| {
        queue_import(
            &store,
            &mut &bytes[..size],
            "a.STEP",
            Unit::Millimetre,
            None,
            None,
        )
    };
    assert!(queue(limit).is_ok());
    assert!(matches!(queue(limit + 1), Err(Error::Job(_))));
}

#[test]
fn a_file_stays_with_where_it_is_from() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let origin = |title: &str| Origin {
        site: "A website".to_owned(),
        page: Some("https://example.org/1".to_owned()),
        title: Some(title.to_owned()),
        creator: None,
        licence: Some("CC BY 4.0".to_owned()),
        evidence: None,
        generated: title == "Two",
    };
    let cube = repository().join("rust/reference/inputs/cube-binary.stl");
    let cube = fs::read(cube).unwrap();
    let add = |into: Option<i64>, origin: Option<Origin>| {
        let place = |project| Place {
            project,
            plate: "1".to_owned(),
        };
        let (mm, into) = (Unit::Millimetre, into.map(place));
        queue_import(&store, &mut &cube[..], "cube.stl", mm, into, origin).unwrap();
        run(&store, &worker()).result.unwrap()["project"]
            .as_i64()
            .unwrap()
    };
    // The same file twice, from two places, and once from who knows where.
    let project = add(None, Some(origin("One")));
    add(Some(project), Some(origin("Two")));
    add(Some(project), None);
    let id = ProjectId(project);
    let latest = store.project(id).unwrap().current_revision;
    let scene = store.revision(id, latest).unwrap().scene;
    let scene: Scene<i64> = serde_json::from_value(scene).unwrap();
    let origins: Vec<_> = scene.imports.iter().map(|i| i.origin.clone()).collect();
    assert_eq!(origins, [Some(origin("One")), Some(origin("Two")), None]);
    // Nobody knows how large the generated one is meant to be.
    let unknown: Vec<_> = scene.objects.iter().map(|o| o.size_unknown).collect();
    assert_eq!(unknown, [false, true, false]);
    let hash = |file: i64| store.asset(AssetId(file)).unwrap().sha256;
    let files = scene.imports.iter().map(|i| hash(i.file.unwrap()));
    let files: Vec<_> = files.collect();
    assert!(files.iter().all(|file| *file == files[0]));
}

#[test]
fn a_file_can_be_added_to_a_project() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let model =
        |name: &str| fs::read(repository().join("rust/reference/inputs").join(name)).unwrap();
    let mm = Unit::Millimetre;
    let lamp = import_bytes(&store, &model("bambu-project.3mf"), "lamp.3mf", mm);
    let project = lamp.result.unwrap()["project"].as_i64().unwrap();
    let add = |name: &str, plate: &str| {
        let place = Place {
            project,
            plate: plate.to_owned(),
        };
        queue_import(&store, &mut &*model(name), name, mm, Some(place), None).unwrap();
        run(&store, &worker())
    };
    let latest = || {
        let revision = store.project(ProjectId(project)).unwrap().current_revision;
        let scene = store.revision(ProjectId(project), revision).unwrap().scene;
        let scene: Scene<i64> = serde_json::from_value(scene).unwrap();
        scene.check().unwrap();
        (revision, scene)
    };
    let (_, before) = latest();

    let job = add("cube-binary.stl", "4");
    assert_eq!(
        job.result.unwrap(),
        json!({"project": project, "added": true})
    );
    let (revision, scene) = latest();
    assert_eq!((revision, scene.objects.len()), (2, 8));
    let cube = &scene.objects[7];
    assert_eq!((cube.name.as_str(), cube.import), ("cube-binary", Some(1)));
    assert_eq!(scene.plates[1].objects.last(), Some(&cube.id));
    assert_eq!(scene.objects[..7], before.objects[..]);

    // The same project again: its plates come after, and its filaments are the same ones.
    add("bambu-project.3mf", "1");
    let (_, scene) = latest();
    assert_eq!((scene.objects.len(), scene.plates.len()), (15, 6));
    assert_eq!(scene.filaments, before.filaments);
    let ids: Vec<_> = scene.plates.iter().map(|plate| plate.id.as_str()).collect();
    assert_eq!(ids, ["1", "4", "unassigned", "2", "3", "5"]);
    assert_eq!(scene.objects[8].filament, before.objects[0].filament);
    assert_eq!(
        scene.objects[8].face_filaments,
        before.objects[0].face_filaments
    );
    assert_ne!(scene.objects[8].group, scene.objects[0].group);
    assert_eq!(scene.objects[8].group, scene.objects[9].group);

    // If the plate is gone, the first one takes it.
    add("cube-binary.stl", "gone");
    assert_eq!(latest().1.plates[0].objects.len(), 4);
    // Too much for one project: nothing changes.
    let full = loop {
        let before = latest();
        let job = add("bambu-project.3mf", "1");
        if job.state == JobState::Failed {
            assert_eq!(latest(), before);
            break job.error.unwrap();
        }
        assert!(latest().1.objects.len() <= 128);
    };
    assert!(full.contains("128 objects"), "{full}");
}
