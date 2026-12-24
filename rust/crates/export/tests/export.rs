use flate2::read::DeflateDecoder;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap},
    fs,
    io::Read as _,
    sync::Arc,
};
use studio_cad::Solid;
use studio_core::{Error, Store};
use studio_export::{EXPORT, Export, export, threemf, zip};
use studio_mesh::{Mesh, Model, Role, STUDIO_NOTES, Transform, Unit, fingerprint};
use studio_reference::{Answer, cases, repository};
use studio_scene::{
    Base, EdgeKind, Edges, Filament, Force, Holes, LostPaint, Object, Plate, Recipe, Scene,
};
use studio_worker::{Failure, Limits, Output, Worker};

/// A scene, and what's in its files.
#[derive(Clone)]
struct Project {
    scene: Scene<String>,
    files: HashMap<String, Vec<u8>>,
}

impl Project {
    /// What importing a file gives.
    fn import(bytes: &[u8], format: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("input"), bytes).unwrap();
        let request = json!({ "format": format, "file_name": "x", "unit": "Millimetre" });
        let mut output = Output::new(folder.path().to_owned());
        let scene = studio_import::work(request, folder.path(), &mut output).unwrap();
        let scene: Scene<String> = serde_json::from_value(scene).unwrap();
        scene.check().unwrap();
        let mut files = HashMap::new();
        let scene = scene.map_files(|_, name| {
            let bytes = fs::read(folder.path().join(&name))?;
            files.insert(name.clone(), bytes);
            Ok::<_, std::io::Error>(name)
        });
        Self {
            scene: scene.unwrap(),
            files,
        }
    }

    fn mesh(&self, name: &str) -> Arc<Mesh> {
        Arc::new(Mesh::from_stl(&self.files[name], Unit::Millimetre).unwrap())
    }

    fn to_3mf(&self, plate: Option<&str>) -> Result<Vec<u8>, String> {
        let mut meshes: HashMap<String, Arc<Mesh>> = HashMap::new();
        let mut find = |name: &String| {
            let mesh = meshes.entry(name.clone());
            Ok(mesh.or_insert_with(|| self.mesh(name)).clone())
        };
        threemf::write(&self.scene, plate, &mut find).map_err(reason)
    }

    fn add(&mut self, mesh: &Mesh, change: impl FnOnce(&mut Object<String>)) -> u32 {
        let id = self.scene.objects.iter().map(|o| o.id).max().unwrap_or(0) + 1;
        let file = format!("{}.stl", fingerprint(&mesh.to_stl()));
        self.files.insert(file.clone(), mesh.to_stl());
        let mut object = Object {
            id,
            name: format!("Part {id}"),
            transform: Transform::IDENTITY,
            mesh: file,
            solid: None,
            report: mesh.report(),
            bounds: mesh.bounds(),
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
        };
        change(&mut object);
        object.bounds = mesh.placed_bounds(&object.transform).unwrap();
        self.scene.objects.push(object);
        self.scene.plates[0].objects.push(id);
        id
    }
}

fn reason(failure: Failure) -> String {
    match failure {
        Failure::Refused(reason) => reason,
        Failure::Io(error) => panic!("{error}"),
    }
}

fn block(size: [f64; 3]) -> Mesh {
    let [width, depth, height] = size;
    let base = Base::Block {
        width,
        depth,
        height,
    };
    studio_edit::build(&Recipe::new(base)).unwrap()
}

/// What a 3MF file can't hold, or that says where the project came from.
fn kept(scene: &Scene<String>) -> Scene<String> {
    let mut scene = scene.clone();
    scene.imports.clear();
    for object in &mut scene.objects {
        (object.solid, object.texture) = (None, None);
        (object.import, object.source) = (None, None);
    }
    scene
}

fn comes_back(project: &Project, plate: Option<&str>) -> Project {
    let back = Project::import(&project.to_3mf(plate).unwrap(), "ThreeMf");
    let findings = &back.scene.imports[0].findings;
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].feature, "studioNotes");
    assert!(back.scene.imports[0].unread_parts.is_empty());
    let from_here = |object: &Object<String>| object.import == Some(0) && object.source.is_some();
    assert!(back.scene.objects.iter().all(from_here));
    back
}

#[test]
fn every_recorded_model_comes_back_as_it_was() {
    let mut count = 0;
    for case in cases().unwrap() {
        let format = match case.name.rsplit_once('.').unwrap().1 {
            "stl" => "Stl",
            "step" => "Step",
            "3mf" => "ThreeMf",
            "glb" => "Glb",
            _ => "Gltf",
        };
        if matches!(case.answer, Answer::Refused(_)) {
            continue;
        }
        let project = Project::import(&fs::read(&case.path).unwrap(), format);
        let back = comes_back(&project, None);
        show(
            &format!("{}.3mf", case.name),
            &project.to_3mf(None).unwrap(),
        );
        assert_eq!(kept(&back.scene), kept(&project.scene), "{}", case.name);
        // And once more, from what came back.
        let again = comes_back(&back, None);
        assert_eq!(kept(&again.scene), kept(&back.scene), "{}", case.name);
        count += 1;
    }
    assert!(count > 20, "{count}");
}

/// Two plates with something of everything on them.
fn everything() -> Project {
    let mut project = Project {
        scene: Scene::blank(),
        files: HashMap::new(),
    };
    let colour = |id: u32, name: Option<&str>| Filament {
        id,
        material: "PLA".to_owned(),
        name: name.map(str::to_owned),
        colour: [id as u8, 200, 30, if id == 7 { 128 } else { 255 }],
    };
    project.scene.filaments = vec![
        colour(4, Some("Ruby \"<&>\" 红")),
        colour(7, None),
        colour(9, Some("Never used")),
    ];
    let small = block([20.0, 10.0, 5.0]);
    let recipe = Recipe {
        base: Base::Block {
            width: 20.0,
            depth: 10.0,
            height: 5.0,
        },
        edges: None,
        holes: Vec::new(),
    };
    // Turned by a little, mirrored, and stretched, with numbers that don't end.
    let slanted = Transform::new([
        [-1.1 / 3.0, 1e-17, 2.0 / 7.0, 100.1],
        [1.0 / 3.0, 0.7, 1.0 / 9.0, 1.0 / 3.0],
        [0.0, -2.0 / 3.0, 1.9, 1e-7],
    ]);
    project.add(&small, |object| {
        object.name = "A & <b> \"c\" 'd' – 零件".to_owned();
        object.transform = slanted.unwrap();
        object.recipe = Some(recipe);
        object.filament = Some(4);
        object.face_filaments = BTreeMap::from([(0, 7), (3, 4), (11, 7)]);
        object.support_paint = BTreeMap::from([(1, Force::Enforce), (2, Force::Block)]);
        object.seam_paint = BTreeMap::from([(5, Force::Enforce)]);
        object.lost_paint.seams = 3;
        object.group = Some(2);
    });
    // The rest of the group: one that prints, and one that doesn't.
    project.add(&small, |object| {
        object.group = Some(2);
        object.colour = Some([1, 2, 3, 4]);
        object.corner_colours =
            BTreeMap::from([(4, [[9, 9, 9, 255], [8, 8, 8, 255], [7, 7, 7, 0]])]);
    });
    project.add(&block([1.0; 3]), |object| {
        object.group = Some(2);
        object.printable = false;
        object.role = Role::Other;
        object.vendor_role = Some("negative_part".to_owned());
        let paint = BTreeMap::from([("paint_color".to_owned(), "4C".to_owned())]);
        object.vendor_paint = BTreeMap::from([(2, paint)]);
    });
    // Painted, but without a colour of its own.
    let painted = project.add(&small, |object| {
        object.role = Role::Support;
        object.face_filaments = BTreeMap::from([(6, 7)]);
    });
    let copy = project.add(&small, |object| object.name = "Copy".to_owned());
    project.scene.plates[0].name = Some("Front \"left\"".to_owned());
    project.scene.plates[0]
        .objects
        .retain(|id| *id != copy && *id != painted);
    project.scene.plates.push(Plate {
        id: "b".to_owned(),
        name: None,
        objects: vec![copy, painted],
    });
    project.scene.plates.push(Plate {
        id: "empty".to_owned(),
        name: Some("Nothing yet".to_owned()),
        objects: Vec::new(),
    });
    project.scene.check().unwrap();
    project
}

#[test]
fn everything_studio_knows_comes_back() {
    let project = everything();
    let back = comes_back(&project, None);
    assert_eq!(kept(&back.scene), kept(&project.scene));

    // One plate has only its own parts, and the filaments they use.
    let plate = comes_back(&project, Some("b"));
    let mut expected = kept(&project.scene);
    expected.plates.remove(2);
    expected.plates.remove(0);
    expected
        .objects
        .retain(|object| expected.plates[0].objects.contains(&object.id));
    expected.filaments.retain(|filament| filament.id == 7);
    assert_eq!(kept(&plate.scene), expected);

    assert!(
        project
            .to_3mf(Some("empty"))
            .unwrap_err()
            .contains("nothing")
    );
    assert!(project.to_3mf(Some("c")).unwrap_err().contains("isn't in"));
    // The same project always gives the same file.
    assert_eq!(project.to_3mf(None), project.to_3mf(None));
}

fn unpack(file: &[u8]) -> Vec<(String, Vec<u8>)> {
    let number = |at: usize, size: usize| {
        let bytes = file[at..at + size].iter().rev();
        bytes.fold(0, |sum, byte| sum << 8 | usize::from(*byte))
    };
    let (mut files, mut at) = (Vec::new(), 0);
    while file[at..].starts_with(b"PK\x03\x04") {
        let (packed, name) = (number(at + 18, 4), number(at + 26, 2));
        let start = at + 30 + name;
        let mut bytes = Vec::new();
        DeflateDecoder::new(&file[start..start + packed])
            .read_to_end(&mut bytes)
            .unwrap();
        let name = String::from_utf8(file[at + 30..start].to_vec()).unwrap();
        files.push((name, bytes));
        at = start + packed;
    }
    files
}

fn repack(file: &[u8], mut change: impl FnMut(&str, &mut Vec<u8>)) -> Vec<u8> {
    let mut files = unpack(file);
    for (name, bytes) in &mut files {
        change(name, bytes);
    }
    let files: Vec<_> = files.iter().map(|(n, b)| (n.as_str(), &b[..])).collect();
    zip::pack(&files)
}

/// Set STUDIO_EXPORTS to a folder to open the files in other programs.
fn show(name: &str, file: &[u8]) {
    if let Some(folder) = std::env::var_os("STUDIO_EXPORTS") {
        fs::write(std::path::Path::new(&folder).join(name), file).unwrap();
    }
}

/// What another program sees, which knows nothing of the notes.
#[test]
fn other_programs_get_shapes_places_names_and_colours() {
    let project = everything();
    let file = project.to_3mf(None).unwrap();
    show("everything.3mf", &file);
    let files = unpack(&file);
    let names: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "[Content_Types].xml",
            "_rels/.rels",
            "3D/3dmodel.model",
            STUDIO_NOTES
        ]
    );
    let model = Model::from_3mf(&file).unwrap();
    let found: Vec<_> = model
        .objects
        .iter()
        .map(|object| (object.name.as_str(), object.printable, object.role))
        .collect();
    assert_eq!(
        found,
        [
            ("A & <b> \"c\" 'd' – 零件", true, Role::Model),
            ("Part 2", true, Role::Model),
            ("Part 3", false, Role::Model),
            ("Copy", true, Role::Model),
            ("Part 4", true, Role::Model),
        ],
        "Bambu Studio only opens files with ordinary parts"
    );
    let names: Vec<_> = model.filaments.iter().map(|f| f.name.as_deref()).collect();
    assert_eq!(
        names,
        [
            Some("Ruby \"<&>\" 红 (PLA)"),
            Some("PLA"),
            Some("Never used (PLA)")
        ]
    );
    assert_eq!(model.filaments[1].colour, [7, 200, 30, 128]);
    let [first, second, _, copy, painted] = &model.objects[..] else {
        panic!("five parts");
    };
    assert_eq!(first.filament, Some(0));
    // The one that's painted with the filament it has anyway isn't special.
    assert_eq!(*first.face_filaments, BTreeMap::from([(0, 1), (11, 1)]));
    assert_eq!(second.colour, Some([1, 2, 3, 4]));
    assert_eq!(second.corner_colours.as_ref().unwrap()[&4][2], [7, 7, 7, 0]);
    assert_eq!(*painted.face_filaments, BTreeMap::from([(6, 1)]));
    assert!(
        painted.colour.is_some(),
        "the rest of it needs a colour too"
    );
    assert_eq!(copy.colour, None);
    // Parts of a group are one thing, unless only some of them print.
    let builds = |object: &studio_mesh::Object| match &object.source {
        studio_mesh::Source::ThreeMf(assembly) => assembly.build,
        other => panic!("{other:?}"),
    };
    let builds: Vec<_> = model.objects.iter().map(builds).collect();
    assert_eq!(builds, [0, 0, 1, 2, 3]);
    // The second plate is next to the first.
    let corner = copy.mesh.placed_bounds(&copy.transform).unwrap().min;
    assert!(
        (corner[0] - 307.2).abs() < 1e-9 && corner[1] == 0.0,
        "{corner:?}"
    );
}

#[test]
fn a_file_that_another_program_changed_is_read_like_any_other() {
    let project = everything();
    let file = project.to_3mf(None).unwrap();
    let import = |file: &[u8]| {
        let scene = Project::import(file, "ThreeMf").scene;
        let findings = scene.imports[0].findings.iter();
        let left_out = findings.filter(|f| f.feature == "studioNotes").count();
        (scene, left_out)
    };
    let is_plain = |file: &[u8]| {
        let (scene, left_out) = import(file);
        assert_eq!(left_out, 1);
        assert_eq!((scene.objects.len(), scene.plates.len()), (5, 1));
        assert!(scene.objects.iter().all(|object| object.recipe.is_none()));
    };
    is_plain(&repack(&file, |name, bytes| {
        if name.ends_with(".model") {
            let text = String::from_utf8(bytes.clone()).unwrap();
            assert!(text.contains(" printable=\"0\""));
            *bytes = text.replace(" printable=\"0\"", "").into_bytes();
        }
    }));

    // Notes that are damaged, or don't fit what's in the file.
    let with_notes = |change: &dyn Fn(&mut Value)| {
        repack(&file, |name, bytes| {
            if name == STUDIO_NOTES {
                let mut notes = serde_json::from_slice(bytes).unwrap();
                change(&mut notes);
                *bytes = serde_json::to_vec(&notes).unwrap();
            }
        })
    };
    assert_eq!(comes_back_from(&with_notes(&|_| {})), kept(&project.scene));
    let changes: [&dyn Fn(&mut Value); 11] = [
        &|notes| *notes = json!("something else"),
        &|notes| notes["model"] = json!("0".repeat(64)),
        &|notes| notes["scene"]["format"] = json!(99),
        &|notes| notes["scene"]["surprise"] = json!(1),
        &|notes| notes["scene"]["objects"][0]["mesh"] = json!(1),
        &|notes| notes["scene"]["objects"][0]["mesh"] = json!(5),
        &|notes| notes["scene"]["objects"][0]["solid"] = json!(1),
        &|notes| notes["scene"]["objects"][0]["report"]["volume"] = json!(1.0),
        &|notes| notes["scene"]["objects"][0]["filament"] = json!(8),
        &|notes| notes["scene"]["plates"][0]["objects"] = json!([]),
        &|notes| drop(notes["scene"]["objects"].as_array_mut().unwrap().pop()),
    ];
    for change in changes {
        is_plain(&with_notes(change));
    }

    // Notes that say something else than the model does, although their fingerprint is right. Other
    // programs and Studio would show different things then.
    fn part(notes: &mut Value) -> &mut Value {
        &mut notes["scene"]["objects"][0]
    }
    let changes: [&dyn Fn(&mut Value); 6] = [
        &|notes| part(notes)["transform"][0][3] = json!(101.0),
        &|notes| {
            // Mirrored and larger, with the size to match.
            let object = &mut notes["scene"]["objects"][3];
            object["transform"] = json!([[-3, 0, 0, 100], [0, 2, 0, 0], [0, 0, 5, 0]]);
            object["bounds"] = json!({ "min": [40, 0, 0], "max": [100, 20, 25] });
        },
        &|notes| part(notes)["printable"] = json!(false),
        &|notes| {
            // On another plate, so somewhere else in the file.
            let plates = notes["scene"]["plates"].as_array_mut().unwrap();
            plates.swap(0, 1);
        },
        &|notes| notes["scene"]["plates"][2]["id"] = json!("a\u{7}b"),
        &|notes| {
            let long = "x".repeat(20_000);
            notes["scene"]["objects"][2]["vendor_paint"]["2"]["paint_color"] = json!(long);
        },
    ];
    for change in changes {
        is_plain(&with_notes(change));
    }
    // Numbers that leave no room for the next one, or that can't be added up.
    let huge: [&dyn Fn(&mut Value); 5] = [
        &|notes| {
            part(notes)["id"] = json!(u32::MAX);
            let ids = notes["scene"]["plates"][0]["objects"]
                .as_array_mut()
                .unwrap();
            let id = ids.iter_mut().find(|id| **id == json!(1));
            *id.unwrap() = json!(u32::MAX);
        },
        &|notes| part(notes)["group"] = json!(u32::MAX),
        // A project can have this one, but then nothing could be added to it.
        &|notes| part(notes)["group"] = json!(1_000_000_000),
        &|notes| {
            notes["scene"]["filaments"][2]["id"] = json!(u32::MAX);
        },
        &|notes| part(notes)["lost_paint"]["seams"] = json!(u64::MAX),
    ];
    for change in huge {
        is_plain(&with_notes(change));
    }
    is_plain(&repack(&file, |name, bytes| {
        if name == STUDIO_NOTES {
            bytes.truncate(100);
        }
    }));
}

/// Names from a file are as short as all others, however long they are there.
#[test]
fn names_in_notes_are_tidied_like_any_other() {
    let project = everything();
    let file = project.to_3mf(None).unwrap();
    let file = repack(&file, |name, bytes| {
        if name == STUDIO_NOTES {
            let mut notes: Value = serde_json::from_slice(bytes).unwrap();
            let scene = &mut notes["scene"];
            let words: Vec<_> = (0..300_000).map(|n: u32| n.to_string()).collect();
            let odd = format!("\u{7}long {}\n", words.join(" "));
            scene["objects"][0]["name"] = json!(odd);
            scene["objects"][2]["vendor_role"] = json!(odd);
            scene["plates"][0]["name"] = json!(odd);
            scene["filaments"][0]["name"] = json!(odd);
            scene["filaments"][0]["material"] = json!("\n");
            *bytes = serde_json::to_vec(&notes).unwrap();
        }
    });
    let scene = Project::import(&file, "ThreeMf").scene;
    assert_eq!(scene.imports[0].findings[0].feature, "studioNotes");
    assert_eq!(scene.plates.len(), 3, "they still count");
    let filament = &scene.filaments[0];
    let names = [
        &scene.objects[0].name,
        scene.objects[2].vendor_role.as_ref().unwrap(),
        scene.plates[0].name.as_ref().unwrap(),
        filament.name.as_ref().unwrap(),
    ];
    for name in names {
        assert!(
            name.starts_with("long 0 1 2") && name.len() <= 160,
            "{}",
            name.len()
        );
    }
    assert_eq!(filament.material, "Filament");
}

/// A part can only have the dimensions of its own shape. Otherwise a STEP file would hold another
/// part than the one that shows.
#[test]
fn dimensions_that_give_another_shape_are_left_out() {
    let mut project = everything();
    let file = project.to_3mf(None).unwrap();
    let with = |recipe: Value| {
        let file = repack(&file, |name, bytes| {
            if name == STUDIO_NOTES {
                let mut notes: Value = serde_json::from_slice(bytes).unwrap();
                notes["scene"]["objects"][0]["recipe"] = recipe.clone();
                *bytes = serde_json::to_vec(&notes).unwrap();
            }
        });
        Project::import(&file, "ThreeMf").scene
    };
    let block = |width: f64, holes: Value| {
        json!({ "base": { "shape": "block", "width": width, "depth": 10.0, "height": 5.0 },
            "edges": null, "holes": holes })
    };
    // Its own ones, and written by a computer that rounds a little differently.
    for width in [20.0, 20.000_000_1] {
        let scene = with(block(width, json!([])));
        assert!(scene.objects[0].recipe.is_some());
        assert_eq!(scene.imports[0].findings.len(), 1);
    }
    let ball = json!({ "base": { "shape": "sphere", "diameter": 77.0 }, "edges": null,
        "holes": [] });
    let hole = json!([{ "start": [5.0, 5.0, -1.0], "direction": [0.0, 0.0, 1.0],
        "diameter": 0.5, "depth": 9.0, "count": 1, "step": [0.0, 0.0, 0.0] }]);
    for recipe in [ball, block(20.5, json!([])), block(20.0, hole)] {
        let scene = with(recipe);
        assert!(scene.objects[0].recipe.is_none());
        let findings = &scene.imports[0].findings;
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[1].feature, "dimensions");
        assert!(
            findings[1].detail.contains("A & <b>"),
            "{}",
            findings[1].detail
        );
        // The rest is as it was.
        project.scene.objects[0].recipe = None;
        assert_eq!(kept(&scene), kept(&project.scene));
    }
}

/// Models can have a colour of their own at every corner. That's more than a 3MF can hold.
#[test]
fn a_part_with_very_many_colours_can_be_exported() {
    let library = Library::new();
    let ball = studio_edit::build(&Recipe {
        base: Base::Sphere { diameter: 40.0 },
        edges: None,
        holes: Vec::new(),
    });
    let mut meshes = vec![ball.unwrap()];
    // Copies next to each other, until there are enough triangles.
    while meshes.len() < 12 {
        let away = Transform::new([
            [1.0, 0.0, 0.0, 50.0 * meshes.len() as f64],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ]);
        meshes.push(meshes[0].placed(&away.unwrap()).unwrap());
    }
    let whole = Mesh::from_stl(&Mesh::all_to_stl(&meshes), Unit::Millimetre).unwrap();
    let triangles = whole.triangles().len() as u32;
    assert!(triangles > 10_500, "{triangles}");
    let mut project = Project {
        scene: Scene::blank(),
        files: HashMap::new(),
    };
    let colour = |n: u32| {
        [
            (n % 256) as u8,
            (n / 256 % 256) as u8,
            (n / 65_536 * 40) as u8,
            255,
        ]
    };
    project.add(&whole, |object| {
        object.corner_colours = (0..triangles.min(29_000))
            .map(|face| (face, [0, 1, 2].map(|corner| colour(face * 3 + corner))))
            .collect();
    });
    let scene = library.take_in(&project);
    let (file, notes) = library
        .export(&scene, Export::ThreeMf { plate: None })
        .unwrap();
    assert!(
        notes.iter().any(|note| note.contains("more colours")),
        "{notes:?}"
    );
    let seen = Model::from_3mf(&file).unwrap();
    let seen = seen.objects[0].corner_colours.clone().unwrap();
    for (face, colours) in &project.scene.objects[0].corner_colours {
        for (was, is) in colours.iter().zip(&seen[face]) {
            let near = was.iter().zip(is).all(|(was, is)| was.abs_diff(*is) <= 15);
            assert!(near, "{was:?} {is:?}");
        }
    }
    // Studio itself gets back every one of them.
    assert_eq!(comes_back_from(&file), kept(&project.scene));
}

fn comes_back_from(file: &[u8]) -> Scene<String> {
    kept(&Project::import(file, "ThreeMf").scene)
}

/// The store, with a project's files in it.
struct Library {
    store: Store,
    _folder: tempfile::TempDir,
}

impl Library {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        Self {
            store: Store::open(folder.path()).unwrap(),
            _folder: folder,
        }
    }

    fn take_in(&self, project: &Project) -> Scene<i64> {
        let mut numbers = HashMap::new();
        let scene = project.scene.clone();
        scene
            .map_files(|kind, name| {
                if let Some(number) = numbers.get(&name) {
                    return Ok::<i64, Error>(*number);
                }
                let mut bytes = &project.files[&name][..];
                let staged = self.store.stage(&mut bytes, &name, kind.name())?;
                let number = self.store.save(|changes| changes.add_asset(&staged))?.0;
                numbers.insert(name, number);
                Ok(number)
            })
            .unwrap()
    }

    fn export(&self, scene: &Scene<i64>, what: Export) -> Result<(Vec<u8>, Vec<String>), String> {
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join(format!("out.{}", what.ending()));
        let done = export(
            &self.store,
            &worker(),
            scene.clone(),
            what,
            &path,
            || Ok(()),
        );
        let done = done.map_err(|error| error.to_string());
        assert_eq!(
            fs::read_dir(place.path()).unwrap().count(),
            usize::from(done.is_ok())
        );
        Ok((fs::read(&path).unwrap_or_default(), done?.notes))
    }
}

fn worker() -> Worker {
    Worker {
        program: env!("CARGO_BIN_EXE_export-worker-for-tests").into(),
        limits: Limits::default(),
    }
}

fn recorded(name: &str) -> Vec<u8> {
    fs::read(repository().join("rust/reference/inputs").join(name)).unwrap()
}

#[test]
fn picked_parts_go_into_one_stl_file_where_they_are() {
    let (library, project) = (Library::new(), everything());
    let scene = library.take_in(&project);
    let what = Export::Stl {
        objects: vec![1, 3, 5],
    };
    let (file, notes) = library.export(&scene, what).unwrap();
    assert_eq!(
        notes,
        [
            "Part 3 doesn't print, so it isn't in the file.",
            "It only has the shape, without colours, filaments or paint."
        ]
    );
    show("picked.stl", &file);
    let mesh = Mesh::from_stl(&file, Unit::Millimetre).unwrap();
    let picked: Vec<_> = scene
        .objects
        .iter()
        .filter(|o| [1, 5].contains(&o.id))
        .collect();
    let triangles: usize = picked.iter().map(|object| object.report.triangles).sum();
    assert_eq!(mesh.triangles().len(), triangles);
    let bounds = picked.iter().map(|object| object.bounds);
    let bounds = bounds.reduce(|a, b| a.with(&b)).unwrap();
    for axis in 0..3 {
        assert!((mesh.bounds().min[axis] - bounds.min[axis]).abs() < 1e-4);
        assert!((mesh.bounds().max[axis] - bounds.max[axis]).abs() < 1e-4);
    }
    // The first one is mirrored. Its faces still point outwards.
    let volume = mesh.report().volume.unwrap();
    let expected =
        |object: &&Object<i64>| object.report.volume.unwrap() * object.transform.volume_factor();
    let expected: f64 = picked.iter().map(expected).sum();
    assert!((volume - expected).abs() < 1e-3, "{volume} {expected}");
    // Nothing was lost here, so there's nothing to say.
    let plain = Export::Stl { objects: vec![5] };
    assert!(library.export(&scene, plain).unwrap().1.is_empty());
    let nothing = library.export(&scene, Export::Stl { objects: vec![99] });
    assert_eq!(nothing.unwrap_err(), "There's nothing to export.");
}

#[test]
fn exact_shapes_go_into_step_files() {
    let library = Library::new();
    let cylinder = repository().join("rust/reference/inputs/solid-bounds-cylinder.step");
    let mut project = Project::import(&fs::read(cylinder).unwrap(), "Step");
    project.scene.objects[0].name = "Rod".to_owned();
    let recipe = Recipe {
        base: Base::Block {
            width: 30.0,
            depth: 20.0,
            height: 10.0,
        },
        edges: Some(Edges {
            kind: EdgeKind::Round,
            size: 3.0,
        }),
        holes: vec![Holes {
            start: [15.0, 10.0, 11.0],
            direction: [0.0, 0.0, -1.0],
            diameter: 4.0,
            depth: 12.0,
            count: 1,
            step: [0.0; 3],
        }],
    };
    // On its side and twice as large.
    let turned = Transform::new([
        [2.0, 0.0, 0.0, 50.0],
        [0.0, 0.0, -2.0, 60.0],
        [0.0, 2.0, 0.0, 5.0],
    ]);
    let made = studio_edit::build(&recipe).unwrap();
    let plate = project.add(&made, |object| {
        object.name = "Plate".to_owned();
        object.recipe = Some(recipe);
        object.transform = turned.unwrap();
    });
    let mesh = project.add(&block([1.0; 3]), |object| object.name = "Scan".to_owned());
    let mut scene = library.take_in(&project);
    let objects = vec![1, plate];
    let (file, notes) = library
        .export(
            &scene,
            Export::Step {
                objects: objects.clone(),
            },
        )
        .unwrap();
    assert!(notes.is_empty());
    show("exact.step", &file);
    let mut solids = Solid::from_step(&file).unwrap();
    solids.sort_by(|a, b| a.volume().total_cmp(&b.volume()));
    let [rod, made] = &solids[..] else {
        panic!("two solids");
    };
    let pi = std::f64::consts::PI;
    let near = |found: f64, expected: f64| {
        assert!((found - expected).abs() < 1e-5, "{found} isn't {expected}");
    };
    near(
        made.volume(),
        8.0 * (30.0 * 20.0 - 9.0 * (4.0 - pi) - 4.0 * pi) * 10.0,
    );
    near(rod.volume(), pi * 400.0 * 35.0);
    for (solid, min, max) in [
        (rod, [-16.0, -23.0, 8.0], [24.0, 17.0, 43.0]),
        (made, [50.0, 40.0, 5.0], [110.0, 60.0, 45.0]),
    ] {
        let bounds = solid.bounds().unwrap();
        for axis in 0..3 {
            near(bounds.min[axis], min[axis]);
            near(bounds.max[axis], max[axis]);
        }
    }

    let refused = library.export(
        &scene,
        Export::Step {
            objects: vec![1, mesh],
        },
    );
    let reason = refused.unwrap_err();
    assert!(reason.contains("Scan is made of triangles"), "{reason}");
    let stretched = Transform::new([
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]);
    scene.objects[1].transform = stretched.unwrap();
    let reason = library
        .export(&scene, Export::Step { objects })
        .unwrap_err();
    assert!(reason.contains("Plate is stretched"), "{reason}");
}

/// Nothing in an STL file says that something is a cut-out, so it would come out as solid plastic.
#[test]
fn parts_that_do_not_print_stay_out_of_files_that_cannot_say_so() {
    let library = Library::new();
    let mut project = everything();
    let box_of_ten = |project: &mut Project, name: &str, printable: bool| {
        let recipe = Recipe {
            base: Base::Block {
                width: 10.0,
                depth: 10.0,
                height: 10.0,
            },
            edges: None,
            holes: Vec::new(),
        };
        project.add(&block([10.0; 3]), |object| {
            object.name = name.to_owned();
            object.printable = printable;
            object.recipe = Some(recipe);
        })
    };
    project.scene.objects.clear();
    for plate in &mut project.scene.plates {
        plate.objects.clear();
    }
    let shade = box_of_ten(&mut project, "Shade", true);
    let hole = box_of_ten(&mut project, "Cable hole", false);
    let spare = box_of_ten(&mut project, "Spare", false);
    let scene = library.take_in(&project);
    let export = |what: Export| library.export(&scene, what).unwrap();
    let volume = |what: &str, file: &[u8]| -> f64 {
        let all = |model: Model| {
            let volumes = model
                .objects
                .iter()
                .map(|o| o.mesh.report().volume.unwrap());
            volumes.sum()
        };
        match what {
            "stl" => {
                let mesh = Mesh::from_stl(file, Unit::Millimetre).unwrap();
                mesh.report().volume.unwrap()
            }
            "step" => Solid::from_step(file)
                .unwrap()
                .iter()
                .map(Solid::volume)
                .sum(),
            _ => all(Model::from_glb(file).unwrap()),
        }
    };
    let formats: [fn(Vec<u32>) -> Export; 3] = [
        |objects| Export::Stl { objects },
        |objects| Export::Step { objects },
        |objects| Export::Glb { objects },
    ];
    for format in formats {
        let what = format(Vec::new()).ending();
        let near = |file: &[u8]| (volume(what, file) - 1000.0).abs() < 0.01;
        let (file, notes) = export(format(vec![shade, hole]));
        assert!(near(&file), "{what}");
        assert_eq!(
            notes[0],
            "Cable hole doesn't print, so it isn't in the file."
        );
        let (file, notes) = export(format(vec![shade, hole, spare]));
        assert!(near(&file), "{what}");
        assert_eq!(
            notes[0],
            "Cable hole and Spare don't print, so they aren't in the file."
        );
        // If that's all there is, it's what was wanted.
        let (file, notes) = export(format(vec![hole]));
        assert!(near(&file), "{what}");
        assert!(notes[0].contains("an ordinary solid part"), "{notes:?}");
    }
}

#[test]
fn a_glb_file_shows_parts_as_they_are_here() {
    let library = Library::new();
    let mut project = Project::import(&recorded("textured.glb"), "Glb");
    let pictured = project.scene.objects.iter().filter(|o| o.texture.is_some());
    let pictured: Vec<_> = pictured.map(|object| object.id).collect();
    assert!(!pictured.is_empty());
    let more = everything();
    project.scene.filaments = more.scene.filaments.clone();
    let first = more.scene.objects[0].clone();
    let slanted = first.transform;
    let mesh = more.mesh(&first.mesh);
    let painted = project.add(&mesh, |object| {
        object.name = "Slanted".to_owned();
        object.transform = slanted;
        object.filament = Some(4);
        object.face_filaments = BTreeMap::from([(0, 7)]);
    });
    // Paint on a part with a picture covers the picture there.
    let covered = pictured[0];
    let object = project.scene.objects.iter_mut().find(|o| o.id == covered);
    object.unwrap().face_filaments = BTreeMap::from([(1, 7)]);
    let scene = library.take_in(&project);
    let objects: Vec<_> = scene.objects.iter().map(|object| object.id).collect();
    assert!(scene.objects.iter().all(|object| object.printable));
    let (file, notes) = library.export(&scene, Export::Glb { objects }).unwrap();
    assert!(notes.is_empty());
    show("shown.glb", &file);
    let model = Model::from_glb(&file).unwrap();

    for object in &scene.objects {
        let parts: Vec<_> = model
            .objects
            .iter()
            .filter(|o| o.name == object.name)
            .collect();
        let triangles: usize = parts.iter().map(|part| part.mesh.triangles().len()).sum();
        assert_eq!(triangles, object.report.triangles, "{}", object.name);
        let bounds = parts
            .iter()
            .map(|part| part.mesh.placed_bounds(&part.transform).unwrap());
        let bounds = bounds.reduce(|a, b| a.with(&b)).unwrap();
        for axis in 0..3 {
            assert!(
                (bounds.min[axis] - object.bounds.min[axis]).abs() < 1e-3,
                "{}",
                object.name
            );
            assert!(
                (bounds.max[axis] - object.bounds.max[axis]).abs() < 1e-3,
                "{}",
                object.name
            );
        }
        let shows = parts.iter().filter(|part| part.texture.is_some()).count();
        assert_eq!(
            shows,
            usize::from(object.texture.is_some()),
            "{}",
            object.name
        );
        assert_eq!(parts.len(), if object.id == covered { 2 } else { 1 });
        if object.id == painted {
            let colours = parts[0].corner_colours.as_ref().unwrap();
            assert_eq!(colours[&0], [[7, 200, 30, 255]; 3]);
            assert_eq!(colours[&5], [[4, 200, 30, 255]; 3]);
            // It's mirrored, and still the right way out.
            let volume = parts[0].mesh.report().volume.unwrap();
            let expected = 1000.0 * slanted.volume_factor();
            assert!((volume - expected).abs() < 0.1, "{volume} {expected}");
        }
    }
    // Parts that share a picture share it in the file too.
    let pictures: std::collections::HashSet<_> = scene
        .objects
        .iter()
        .filter_map(|object| Some(object.texture.as_ref()?.image))
        .collect();
    let text = String::from_utf8_lossy(&file);
    assert_eq!(text.matches("image/png").count(), pictures.len());
    // The picture is the same file, and it's in the same place on the part.
    let before = Model::from_glb(&recorded("textured.glb")).unwrap();
    let find = |model: &Model, name: &str| {
        let mut objects = model.objects.iter();
        let found = objects.find(|o| o.name == name && o.texture.is_some());
        found.unwrap().texture.clone().unwrap()
    };
    let whole = scene
        .objects
        .iter()
        .find(|o| o.texture.is_some() && o.id != covered);
    let name = &whole.unwrap().name;
    let (was, is) = (find(&before, name), find(&model, name));
    assert_eq!((&was.image, was.sampler), (&is.image, is.sampler));
    let sorted = |corners: &[[[f32; 2]; 3]]| {
        let mut corners: Vec<_> = corners.as_flattened().to_vec();
        corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
        corners
    };
    assert_eq!(sorted(&was.corners), sorted(&is.corners));
}

#[test]
fn a_file_only_appears_once_it_is_complete() {
    let (library, project) = (Library::new(), everything());
    let scene = library.take_in(&project);
    let what = || Export::ThreeMf { plate: None };
    let (file, notes) = library.export(&scene, what()).unwrap();
    assert_eq!(file, project.to_3mf(None).unwrap());
    assert_eq!(
        notes,
        [
            "Only Studio can read the support and seam paint in it.",
            "The paint from another slicer is still in it, but only Studio finds it there.",
            "Parts that don't print are switched off in it. Cut-outs don't cut there.",
            "Supports and surfaces are ordinary parts in it, because Bambu Studio refuses anything else.",
        ]
    );

    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("lamp.3mf");
    fs::write(&path, "the old one").unwrap();
    let there = || fs::read_dir(place.path()).unwrap().count();
    // Cancelled, at any moment.
    for moment in 0..4 {
        let asked = Cell::new(0);
        let check = || {
            asked.set(asked.get() + 1);
            if asked.get() > moment {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        };
        let done = export(
            &library.store,
            &worker(),
            scene.clone(),
            what(),
            &path,
            check,
        );
        assert!(matches!(done, Err(Error::Cancelled)));
        assert_eq!(
            (fs::read(&path).unwrap(), there()),
            (b"the old one".to_vec(), 1)
        );
    }
    let run = |path: &std::path::Path| {
        export(
            &library.store,
            &worker(),
            scene.clone(),
            what(),
            path,
            || Ok(()),
        )
    };
    run(&path).unwrap();
    assert_eq!((fs::read(&path).unwrap(), there()), (file, 1));
    let gone = run(&place.path().join("gone/lamp.3mf")).unwrap_err();
    assert!(gone.to_string().contains("isn't there any more"), "{gone}");
    // The library doesn't keep exports.
    assert_eq!(studio_worker::library_kind("x.3mf"), Some("export"));
    assert_eq!(EXPORT, "export");
}
