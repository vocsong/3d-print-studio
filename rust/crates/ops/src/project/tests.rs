//! Taking a project along, and files that aren't what they seem.

use super::*;
use serde_json::json;
use std::{fs, path::PathBuf};
use studio_mesh::{MAX_COORDINATE, Role, Sampler};
use studio_scene::{Import, Object, Texture};
use tempfile::{TempDir, tempdir};

pub fn fine() -> Result<(), Error> {
    Ok(())
}

/// In this order, because the folder can only be deleted once the library is closed.
pub fn library() -> (TempDir, Store) {
    let folder = tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    (folder, store)
}

fn cube(size: f64) -> Mesh {
    let corner = |n: usize| [n & 1, n >> 1 & 1, n >> 2].map(|side| side as f64 * size);
    let corners: Vec<_> = (0..8).map(corner).collect();
    let sides = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let halves = sides.map(|[a, b, c, d]| [[a, b, c], [a, c, d]]);
    Mesh::new(&corners, halves.as_flattened()).unwrap()
}

fn moved(x: f64) -> Transform {
    let mut rows = <[[f64; 4]; 3]>::from(Transform::IDENTITY);
    rows[0][3] = x;
    Transform::new(rows).unwrap()
}

fn part(id: u32, mesh: &Mesh, file: i64, place: Transform) -> Object<i64> {
    serde_json::from_value(json!({
        "id": id, "name": format!("Part {id}"), "transform": place, "mesh": file, "solid": null,
        "report": mesh.report(), "bounds": mesh.placed_bounds(&place).unwrap(),
        "role": Role::Model, "printable": true, "filament": 1, "colour": null,
        "vendor_role": null, "texture": null, "import": null, "source": null,
    }))
    .unwrap()
}

/// A part with everything that a part can have: its mesh is file 1, and the others follow.
fn whole_part() -> Object<i64> {
    let mut part = part(1, &cube(10.0), 1, moved(1.0 / 3.0));
    part.solid = Some(2);
    part.texture = Some(Texture {
        image: 3,
        corners: 4,
        sampler: Sampler {
            magnify: None,
            minify: None,
            wrap_s: None,
            wrap_t: None,
        },
    });
    part.import = Some(0);
    part
}

fn origin() -> Import<i64> {
    Import {
        file: Some(5),
        file_name: "lamp.step".to_owned(),
        unit: "MM".to_owned(),
        settings: BTreeMap::new(),
        findings: Vec::new(),
        unread_parts: Vec::new(),
        origin: None,
    }
}

/// The files that go with it, in order.
fn files() -> Vec<(FileKind, Vec<u8>)> {
    vec![
        (FileKind::Mesh, cube(10.0).to_stl()),
        (FileKind::Solid, b"an exact shape".to_vec()),
        (FileKind::Picture, b"a picture".to_vec()),
        (FileKind::PicturePlaces, vec![0; 12 * PLACE_BYTES]),
        (FileKind::Original, b"what it's made from".to_vec()),
    ]
}

fn scene(parts: Vec<Object<i64>>) -> Scene<i64> {
    let mut scene = Scene::blank();
    scene.plates[0].objects = parts.iter().map(|part| part.id).collect();
    scene.objects = parts;
    scene.imports.push(origin());
    scene
}

/// A project with six versions in a library that was empty.
pub fn lamp(store: &Store) -> ProjectId {
    let mut kept = files();
    kept.push((FileKind::Mesh, cube(20.0).to_stl()));
    for (number, (kind, bytes)) in (1..).zip(kept) {
        let name = format!("file {number}");
        let staged = store.stage(&mut &bytes[..], &name, kind.name()).unwrap();
        let file = store.save(|changes| changes.add_asset(&staged)).unwrap();
        assert_eq!(file, AssetId(number));
    }
    let nothing = json!(Scene::<i64>::blank());
    let imported = json!(scene(vec![whole_part()]));
    let second = part(2, &cube(20.0), 6, moved(50.0));
    let edited = json!(scene(vec![whole_part(), second]));
    let import = json!({"operation": "import", "file": 5});
    let edit = json!({"operation": "edit", "edit": {"type": "move"}});
    let details = Details {
        title: "Lamp".to_owned(),
        collection: Some("Home".to_owned()),
        tags: vec!["light".to_owned()],
    };
    let make = |changes: &Changes<'_>| {
        let id = changes.create_project("New", &nothing, &json!({"operation": "create"}))?;
        changes.revise(id, 1, &imported, &import)?;
        changes.revise(id, 2, &edited, &edit)?;
        changes.undo(id, 3)?;
        changes.undo(id, 4)?;
        changes.redo(id, 5)?;
        changes.set_details(id, 1, &details)?;
        Ok(id)
    };
    store.save(make).unwrap()
}

/// Everything about a project, with what its files are in place of their numbers.
pub fn told(store: &Store, id: ProjectId) -> Value {
    let file = |number: i64| {
        let asset = store.asset(AssetId(number)).unwrap();
        store.read_asset(asset.id).unwrap();
        format!("{} {} {}", asset.kind, asset.filename, asset.sha256)
    };
    let mut versions = Vec::new();
    for mut past in store.past(id).unwrap() {
        let scene: Scene<i64> = serde_json::from_value(past.scene).unwrap();
        let Ok(scene) = scene.map_files(|_, number| Ok::<_, Infallible>(file(number)));
        if let Some(number) = past.operation["file"].as_i64() {
            past.operation["file"] = json!(file(number));
        }
        versions.push(json!([past.created_at, past.operation, scene]));
    }
    let project = store.project(id).unwrap();
    json!([
        project.title,
        project.collection,
        project.tags,
        project.current_revision,
        versions
    ])
}

#[test]
fn a_project_moves_with_all_its_versions() {
    let ((_a, mine), (_b, other), place) = (library(), library(), tempdir().unwrap());
    let id = lamp(&mine);
    // The other library has files and projects of its own, so the numbers there are different.
    lamp(&other);
    let path = place.path().join("Lamp.studio-project");
    save_project(&mine, id, &path, &fine).unwrap();
    assert_eq!(fs::read_dir(place.path()).unwrap().count(), 1);
    let there = open_project(&other, &path, &fine).unwrap();
    assert_eq!(there, ProjectId(2));
    assert_eq!(told(&other, there), told(&mine, id));

    // It goes on where it was.
    let steps = other.steps(there).unwrap();
    assert_eq!(steps, mine.steps(id).unwrap());
    assert!(steps.undo.is_some() && steps.redo.is_some());
    other.save(|changes| changes.redo(there, 6)).unwrap();
    let scene = other.revision(there, 7).unwrap().scene;
    assert_eq!(scene, other.revision(there, 3).unwrap().scene);
    // Twice is two projects.
    assert_eq!(
        open_project(&other, &path, &fine).unwrap(),
        ProjectId(there.0 + 1)
    );
}

#[test]
fn nobody_has_to_wait_for_the_end() {
    let ((_a, mine), (_b, other), place) = (library(), library(), tempdir().unwrap());
    let id = lamp(&mine);
    let path = place.path().join("Lamp.studio-project");
    let stop = || Err(Error::Cancelled);
    let stopped = save_project(&mine, id, &path, &stop);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert_eq!(fs::read_dir(place.path()).unwrap().count(), 0);
    save_project(&mine, id, &path, &fine).unwrap();
    let stopped = open_project(&other, &path, &stop);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert!(other.projects().unwrap().is_empty() && other.files().unwrap().is_empty());
    let missing = save_project(&mine, ProjectId(9), &path, &fine);
    assert!(matches!(missing, Err(Error::NotFound(_))));
}

type Files = Vec<(FileKind, Vec<u8>)>;

/// A file with one version of a project in it, before somebody changes something about it.
fn made(change: impl FnOnce(&mut Contents, &mut Files)) -> (PathBuf, TempDir) {
    let mut files = files();
    let version = SavedVersion {
        created_at: "2026-12-24T10:20:30.400Z".to_owned(),
        operation: json!({"operation": "import", "file": 5}),
        scene: scene(vec![whole_part()]),
    };
    let mut contents = Contents {
        title: "Lamp".to_owned(),
        collection: None,
        tags: Vec::new(),
        versions: vec![version],
        files: BTreeMap::new(),
    };
    for (number, (kind, bytes)) in (1..).zip(&files) {
        let saved = SavedFile {
            sha256: hex(&Sha256::digest(bytes)),
            name: "file".to_owned(),
            kind: kind.name().to_owned(),
        };
        contents.files.insert(number, saved);
    }
    change(&mut contents, &mut files);
    let entry = |(_, bytes): &(FileKind, Vec<u8>)| Entry {
        name: stored(&hex(&Sha256::digest(bytes))),
        size: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
    };
    let entries = files.iter().map(entry).collect();
    let open = |wanted: &Entry| -> Result<Box<dyn Read>, Error> {
        let mut all = files.iter();
        let (_, bytes) = all.find(|file| entry(file) == *wanted).unwrap();
        Ok(Box::new(Cursor::new(bytes.clone())))
    };
    let place = tempdir().unwrap();
    let path = place.path().join("a.studio-project");
    write(&path, &contents, entries, &open, &fine).unwrap();
    (path, place)
}

/// Opens it in an empty library. If that fails, nothing of it may be there.
fn opened(path: &Path) -> Result<(TempDir, Store), String> {
    let (folder, store) = library();
    match open_project(&store, path, &fine) {
        Ok(id) => {
            assert_eq!(id, ProjectId(1));
            Ok((folder, store))
        }
        Err(error) => {
            assert!(store.projects().unwrap().is_empty() && store.files().unwrap().is_empty());
            Err(error.to_string())
        }
    }
}

/// Puts other bytes in place of a file.
fn swap(contents: &mut Contents, files: &mut Files, number: usize, bytes: &[u8]) {
    let saved = contents.files.get_mut(&(number as i64)).unwrap();
    saved.sha256 = hex(&Sha256::digest(bytes));
    files[number - 1].1 = bytes.to_vec();
}

#[test]
fn what_a_file_says_about_its_shapes_is_not_believed() {
    let (path, _place) = made(|contents, _| {
        let object = &mut contents.versions[0].scene.objects[0];
        object.report.volume = Some(5.0);
        object.report.triangles = 4;
        object.bounds.max = [1.0; 3];
    });
    let (_folder, store) = opened(&path).unwrap();
    let version = store.past(ProjectId(1)).unwrap().remove(0);
    let scene: Scene<i64> = serde_json::from_value(version.scene).unwrap();
    assert!(scene.objects[0].describes(&cube(10.0)));
    assert_eq!(version.created_at, "2026-12-24T10:20:30.400Z");
}

#[test]
fn a_file_that_cannot_be_right_adds_nothing() {
    let (_folder, _store) = opened(&made(|_, _| {}).0).unwrap();
    type Change = fn(&mut Contents, &mut Files);
    let changes: [(&str, Change); 21] = [
        ("content that's missing", |_, files| drop(files.pop())),
        ("content that nobody asked for", |_, files| {
            files.push((FileKind::Mesh, b"more".to_vec()));
        }),
        ("a file that no version uses", |contents, _| {
            let file = contents.files[&1].clone();
            contents.files.insert(9, file);
        }),
        ("a print file", |contents, _| {
            let mut file = contents.files[&1].clone();
            file.kind = "print-file".to_owned();
            contents.files.insert(9, file);
        }),
        ("a file for something else", |contents, _| {
            contents.files.get_mut(&1).unwrap().kind = "original".to_owned();
        }),
        ("a file that isn't in the list", |contents, _| {
            contents.versions[0].scene.objects[0].solid = Some(9);
        }),
        ("a mesh that isn't one", |contents, files| {
            swap(contents, files, 1, b"solid nothing");
        }),
        ("a picture for another mesh", |contents, files| {
            swap(contents, files, 4, &[0; 11 * PLACE_BYTES]);
        }),
        ("a part that's too far away", |contents, _| {
            let place = moved(MAX_COORDINATE - 5.0);
            contents.versions[0].scene.objects[0].transform = place;
        }),
        ("no versions", |contents, _| contents.versions.clear()),
        ("a part on no plate", |contents, _| {
            contents.versions[0].scene.plates[0].objects.clear();
        }),
        ("a part that's there twice", |contents, _| {
            let scene = &mut contents.versions[0].scene;
            scene.objects.push(scene.objects[0].clone());
        }),
        ("a filament that isn't there", |contents, _| {
            contents.versions[0].scene.objects[0].filament = Some(7);
        }),
        ("paint on a triangle that isn't there", |contents, _| {
            let object = &mut contents.versions[0].scene.objects[0];
            object.face_filaments.insert(12, 1);
        }),
        ("a scene of a newer Studio", |contents, _| {
            contents.versions[0].scene.format = 2;
        }),
        ("no name", |contents, _| contents.title = " ".to_owned()),
        ("a name of two lines", |contents, _| {
            contents.title = "a\nb".to_owned();
        }),
        ("a long tag", |contents, _| {
            contents.tags = vec!["x".repeat(41)];
        }),
        ("an undo that leads nowhere", |contents, _| {
            let undo = json!({"operation": "undo", "revision": 3, "undid": 1});
            contents.versions[0].operation = undo;
        }),
        ("a redo of itself", |contents, _| {
            let redo = json!({"operation": "redo", "revision": 1, "next": null});
            contents.versions[0].operation = redo;
        }),
        ("a redo that goes on nowhere", |contents, _| {
            let mut next = contents.versions[0].clone();
            next.operation = json!({"operation": "redo", "revision": 1, "next": 1});
            contents.versions.push(next);
        }),
    ];
    for (what, change) in changes {
        let (path, _place) = made(change);
        assert!(opened(&path).is_err(), "{what}");
    }
}

/// Names in the file are never used as names on the drive.
#[test]
fn a_file_with_odd_names_adds_nothing() {
    let good = br#"{"title":"a","collection":null,"tags":[],"versions":[],"files":{}}"#;
    let place = tempdir().unwrap();
    let path = place.path().join("a.studio-project");
    for (name, bytes) in [
        ("../evil", &b"evil"[..]),
        ("files/../../evil", b"evil"),
        ("files/evil", b"evil"),
        ("evil", b"evil"),
        ("project.json", b"{}"),
        ("project.json", good),
    ] {
        let list = List {
            kind: KIND.to_owned(),
            version: VERSION,
            about: json!({"studio": "1", "title": "a"}),
            files: vec![Entry {
                name: name.to_owned(),
                size: bytes.len() as u64,
                sha256: hex(&Sha256::digest(bytes)),
            }],
        };
        let open = |_: &Entry| Ok(Box::new(Cursor::new(bytes)) as Box<dyn Read>);
        let write = |to: &mut File| pack::write(to, &list, &open, &|_, _| {}, &fine);
        place_file(&path, write, &fine).unwrap();
        assert!(opened(&path).is_err(), "{name}");
        assert_eq!(fs::read_dir(place.path()).unwrap().count(), 1);
    }
}

#[test]
fn a_damaged_file_adds_nothing() {
    let (path, place) = made(|_, _| {});
    let good = fs::read(&path).unwrap();
    let bad = place.path().join("bad");
    for cut in [0, 10, good.len() / 2, good.len() - 1] {
        fs::write(&bad, &good[..cut]).unwrap();
        assert!(opened(&bad).is_err(), "{cut}");
    }
    let (_folder, store) = library();
    let right = open_project(&store, &path, &fine).unwrap();
    let mut count = 1;
    for at in (0..good.len()).step_by(7) {
        let mut other = good.clone();
        other[at] ^= 0x10;
        fs::write(&bad, other).unwrap();
        // A few bits mean nothing, such as when it was made. Then everything is still there.
        if let Ok(id) = open_project(&store, &bad, &fine) {
            assert_eq!(told(&store, id), told(&store, right), "{at}");
            count += 1;
        }
        assert_eq!(store.projects().unwrap().len(), count, "{at}");
    }
}
