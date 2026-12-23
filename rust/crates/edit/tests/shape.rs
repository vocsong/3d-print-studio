mod common;

use common::{Project, numbers, tidy};
use serde_json::{Value, json};
use std::fs;
use studio_edit::{Blocks, Edit, EditRequest, Edited, File, How, Side, input_name, work};
use studio_mesh::{Mesh, Transform};
use studio_reference::{Answer, Step, chains, differences};
use studio_scene::{Base, EdgeKind, Edges, Holes, Recipe};
use studio_worker::{Failure, Output};

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

fn word(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

/// Python's names for the dimensions of each kind of part.
fn base(kind: &str, sizes: &Value) -> Option<Base> {
    let size = |key: &str| sizes[key].as_f64().unwrap_or(f64::NAN);
    let known: &[&str] = match kind {
        "box" | "rectangle" => &["width", "depth", "height"],
        "cylinder" | "circle" => &["diameter", "height"],
        "sphere" => &["diameter"],
        "openBox" => &["width", "depth", "height", "wall"],
        "tray" => &["width", "depth", "height", "wall", "dividers"],
        "bracket" => &["width", "depth", "height", "wall", "holeDiameter"],
        "spacer" => &["diameter", "holeDiameter", "height"],
        "mountingPlate" | "label" => &["width", "depth", "height", "holeDiameter", "inset"],
        _ => &["pegDiameter", "diametralClearance"],
    };
    if !sizes
        .as_object()
        .unwrap()
        .keys()
        .all(|key| known.contains(&key.as_str()))
    {
        return None;
    }
    let (width, depth, height) = (size("width"), size("depth"), size("height"));
    let (wall, hole, inset) = (size("wall"), size("holeDiameter"), size("inset"));
    let diameter = size("diameter");
    Some(match kind {
        "box" | "rectangle" => Base::Block {
            width,
            depth,
            height,
        },
        "cylinder" | "circle" => Base::Cylinder { diameter, height },
        "sphere" => Base::Sphere { diameter },
        "openBox" => Base::OpenBox {
            width,
            depth,
            height,
            wall,
        },
        "tray" => Base::Tray {
            width,
            depth,
            height,
            wall,
            dividers: size("dividers") as u32,
        },
        "bracket" => Base::Bracket {
            width,
            depth,
            height,
            wall,
            hole,
        },
        "spacer" => Base::Spacer {
            diameter,
            hole,
            height,
        },
        "mountingPlate" => Base::MountingPlate {
            width,
            depth,
            height,
            hole,
            inset,
        },
        "label" => Base::Label {
            width,
            depth,
            height,
            hole,
            inset,
        },
        _ => Base::FitTest {
            peg: size("pegDiameter"),
            clearance: size("diametralClearance"),
        },
    })
}

/// The dimensions of a part, by Python's names.
fn sizes(base: &Base) -> (&'static str, Value) {
    match *base {
        Base::Block {
            width,
            depth,
            height,
        } => (
            "box",
            json!({"width": width, "depth": depth, "height": height}),
        ),
        Base::Spacer {
            diameter,
            hole,
            height,
        } => (
            "spacer",
            json!({"diameter": diameter, "holeDiameter": hole, "height": height}),
        ),
        Base::FitTest { peg, clearance } => (
            "fitCoupon",
            json!({"pegDiameter": peg, "diametralClearance": clearance}),
        ),
        _ => panic!("no recorded step changes this kind"),
    }
}

fn merged(mut a: Value, b: &Value) -> Value {
    let more = b.as_object().unwrap().clone();
    a.as_object_mut().unwrap().extend(more);
    a
}

fn capital(text: &str) -> String {
    let (first, rest) = text.split_at(1);
    first.to_uppercase() + &rest.to_lowercase()
}

/// Python's operation as an edit, or `None` if it can't even be written down in Rust.
fn as_edit(step: &Step, project: &Project) -> Option<Edit> {
    let settings = &step.parameters;
    let objects = project.ids(&step.objects);
    let first = objects.first().copied();
    let optional = |key: &str, usual: f64| settings.get(key).map_or(usual, number);
    let create = |kind: &str, sizes: &Value, name: &str| {
        Some(Edit::Create {
            recipe: Recipe::new(base(kind, sizes)?),
            name: Some(settings.get("name").map_or_else(|| name.to_owned(), word)),
            at: settings.get("origin").map_or([0.0; 3], numbers),
            plate: "1".to_owned(),
        })
    };
    let recipe = || {
        let mut objects = project.scene.objects.iter();
        objects
            .find(|object| Some(object.id) == first)
            .unwrap()
            .recipe
            .clone()
    };
    let blocks = || Blocks {
        onto: first,
        sink: settings.get("mode").is_some_and(|mode| mode == "recess"),
        at: settings.get("origin").map_or([0.0; 3], numbers),
        size: number(&settings["pixelSize"]),
        depth: number(&settings["depth"]),
        name: settings.get("name").map(word),
        plate: None,
    };
    Some(match step.operation.as_str() {
        "createPrimitive" => {
            let kind = word(&settings["shape"]);
            create(&kind, &settings["dimensions"], &capital(&kind))?
        }
        "extrude" => {
            let kind = word(&settings["sketch"]);
            create(&kind, &settings["dimensions"], &capital(&kind))?
        }
        "createTemplate" => {
            let kind = word(&settings["template"]);
            let ours = if ["box", "enclosure"].contains(&kind.as_str()) {
                "openBox"
            } else {
                &kind
            };
            let usual = match ours {
                "openBox" => json!({"width": 40, "depth": 30, "height": 16, "wall": 2}),
                "tray" => json!({"width": 60, "depth": 40, "height": 16, "wall": 2, "dividers": 1}),
                "bracket" => {
                    json!({"width": 30, "depth": 25, "height": 25, "wall": 3, "holeDiameter": 4})
                }
                "spacer" => json!({"diameter": 12, "holeDiameter": 5, "height": 6}),
                "mountingPlate" => {
                    json!({"width": 40, "depth": 30, "height": 3, "holeDiameter": 4, "inset": 6})
                }
                _ => json!({"width": 40, "depth": 20, "height": 2, "holeDiameter": 3, "inset": 4}),
            };
            let given = settings.get("parameters").cloned().unwrap_or(json!({}));
            create(ours, &merged(usual, &given), &capital(&kind))?
        }
        "createFitCoupon" => create("fitCoupon", settings, "Fit coupon")?,
        "setParameters" => {
            let old = recipe()?;
            let (kind, sizes) = sizes(&old.base);
            let base = base(kind, &merged(sizes, &settings["parameters"]))?;
            Edit::Reshape {
                object: first?,
                recipe: Recipe { base, ..old },
            }
        }
        "edgeTreatment" => {
            let mut recipe = recipe()?;
            if recipe.edges.is_some() || !recipe.holes.is_empty() {
                return None;
            }
            recipe.edges = Some(Edges {
                kind: if settings["type"] == "fillet" {
                    EdgeKind::Round
                } else {
                    EdgeKind::Bevel
                },
                size: number(&settings["size"]),
            });
            Edit::Reshape {
                object: first?,
                recipe,
            }
        }
        "patternHoles" => {
            let mut recipe = recipe()?;
            recipe.holes.push(Holes {
                start: numbers(&settings["start"]),
                direction: numbers(&settings["axis"]),
                diameter: number(&settings["diameter"]),
                depth: number(&settings["depth"]),
                count: number(&settings["count"]) as u32,
                step: numbers(&settings["offset"]),
            });
            Edit::Reshape {
                object: first?,
                recipe,
            }
        }
        "move" => Edit::Move {
            objects,
            by: numbers(&settings["offset"]),
        },
        "rotate" => Edit::Turn {
            objects,
            degrees: numbers(&settings["degrees"]),
            around: None,
        },
        "scale" => Edit::Scale {
            objects,
            factors: numbers(&settings["factors"]),
            around: None,
        },
        "planeCut" => Edit::Cut {
            object: first?,
            point: numbers(&settings["point"]),
            direction: numbers(&settings["normal"]),
            keep: match settings.get("keep").and_then(Value::as_str) {
                Some("positive") => Side::Front,
                Some("negative") => Side::Back,
                _ => Side::Both,
            },
        },
        "splitComponents" => Edit::Split { object: first? },
        "removeComponents" => {
            let ids = settings["componentIds"].as_array().unwrap().iter();
            Edit::RemovePieces {
                object: first?,
                pieces: ids.map(|id| word(id)[2..].parse().unwrap()).collect(),
            }
        }
        "boolean" => Edit::Combine {
            how: match settings["type"].as_str().unwrap() {
                "union" => How::Join,
                "difference" => How::Subtract,
                _ => How::Overlap,
            },
            objects,
            keep_tools: settings.get("keepTools").is_some_and(|keep| keep == true),
        },
        "addHole" => Edit::Drill {
            object: first?,
            start: numbers(&settings["start"]),
            direction: numbers(&settings["axis"]),
            diameter: number(&settings["diameter"]),
            depth: number(&settings["depth"]),
        },
        "cutout" => Edit::CutBox {
            object: first?,
            corner: numbers(&settings["origin"]),
            size: ["width", "depth", "height"].map(|key| number(&settings["dimensions"][key])),
        },
        "addBase" => Edit::AddBase {
            object: first?,
            thickness: number(&settings["thickness"]),
            margin: optional("margin", 2.0),
            sink: optional("overlap", 0.05),
        },
        "addText" => Edit::AddText {
            text: word(&settings["text"]),
            put: blocks(),
        },
        "addRelief" => {
            let mut put = blocks();
            put.name = put.name.or(Some("Relief".to_owned()));
            let rows = settings["rows"].as_array().unwrap().iter();
            Edit::AddPicture {
                rows: rows.map(word).collect(),
                put,
            }
        }
        "repair" => Edit::Repair {
            object: first?,
            fix_normals: true,
            fill_small_holes: settings
                .get("fillSmallHoles")
                .is_some_and(|fill| fill == true),
            smallest_piece: 1,
        },
        "remesh" => Edit::Simplify {
            object: first?,
            tolerance: number(&settings["tolerance"]),
        },
        other => panic!("unknown operation {other}"),
    })
}

/// Drops what depends on how a surface is divided into triangles, if that isn't the same.
/// Returns how many objects that was needed for.
fn forgive_triangles(expected: &mut Value, actual: &mut Value) -> usize {
    let mut forgiven = 0;
    let (Some(expected), Some(actual)) = (
        expected["objects"].as_array_mut(),
        actual["objects"].as_array_mut(),
    ) else {
        panic!("a scene has objects");
    };
    for (expected, actual) in expected.iter_mut().zip(actual) {
        if expected["trianglesSha256"] == actual["trianglesSha256"] {
            continue;
        }
        forgiven += 1;
        for object in [expected, actual] {
            object.as_object_mut().unwrap().remove("trianglesSha256");
            let report = object["geometryReport"].as_object_mut().unwrap();
            report.remove("triangles");
            report.remove("vertices");
        }
    }
    forgiven
}

#[test]
fn every_recorded_shape_matches_python() {
    let (mut made, mut refused) = (0, 0);
    let mut forgiven = 0;
    for chain in chains().unwrap() {
        if !["making", "dimensions", "shaping", "drilling"].contains(&chain.name.as_str()) {
            continue;
        }
        let mut project = match &chain.model {
            Some(model) => Project::from_model(model),
            None => Project::empty(),
        };
        for (number, step) in chain.steps.iter().enumerate() {
            let name = format!("{} step {number}, {}", chain.name, step.operation);
            let result = as_edit(step, &project).map(|edit| project.change(&edit));
            match &step.answer {
                Answer::Refused(reason) => {
                    let ok = matches!(result, Some(Ok(_)));
                    assert!(!ok, "{name}: Python refused it: {reason}");
                    refused += 1;
                }
                Answer::Scene(scene) => {
                    let result = result.unwrap_or_else(|| panic!("{name}: can't be written"));
                    (project, _) = result.unwrap_or_else(|error| panic!("{name}: {error}"));
                    let (mut expected, mut actual) = (tidy(scene.clone()), project.describe());
                    let count = forgive_triangles(&mut expected, &mut actual);
                    forgiven += i32::from(count > 0);
                    let found = differences(&expected, &actual, 2e-6);
                    assert_eq!(found, [""; 0], "{name}");
                    made += 1;
                }
            }
        }
    }
    assert_eq!((made, refused), (56, 33));
    // Text is built from other blocks here, exact shapes come from a newer CAD library, and
    // parts with several pieces are put together in another order. The rest is identical.
    let identical = made - forgiven;
    assert!(
        identical >= 14,
        "only {identical} steps gave the same triangles"
    );
}

/// A block with this corner and size, on the first plate.
fn block(corner: [f64; 3], size: [f64; 3]) -> Edit {
    let [width, depth, height] = size;
    Edit::Create {
        recipe: Recipe::new(Base::Block {
            width,
            depth,
            height,
        }),
        name: None,
        at: corner,
        plate: "1".to_owned(),
    }
}

fn after(project: &Project, edits: &[Edit]) -> Project {
    edits.iter().fold(project.clone(), |project, edit| {
        project
            .change(edit)
            .unwrap_or_else(|error| panic!("{edit:?}: {error}"))
            .0
    })
}

fn volumes(project: &Project) -> Vec<f64> {
    let objects = project.scene.objects.iter();
    objects
        .map(|object| {
            let volume = object.report.volume.expect("closed") * object.transform.volume_factor();
            (volume * 1e4).round() / 1e4
        })
        .collect()
}

/// Python pulls the hollow out as an inside-out part.
#[test]
fn a_sealed_hollow_stays_with_the_part_around_it() {
    let subtract = Edit::Combine {
        how: How::Subtract,
        objects: vec![1, 2],
        keep_tools: false,
    };
    let hollow = after(
        &Project::empty(),
        &[
            block([0.0; 3], [20.0; 3]),
            block([5.0; 3], [10.0; 3]),
            subtract,
        ],
    );
    assert_eq!(volumes(&hollow), [7000.0]);
    let error = hollow
        .change(&Edit::Split { object: 1 })
        .map(|_| ())
        .unwrap_err();
    assert!(error.to_string().contains("one piece"));

    // A loose block inside the hollow, with a hollow of its own, and one outside.
    let id = |project: &Project| project.scene.objects.last().unwrap().id;
    let mut project = after(
        &hollow,
        &[block([7.0; 3], [6.0; 3]), block([9.0; 3], [2.0; 3])],
    );
    let (inner, tiny) = (id(&project) - 1, id(&project));
    project = after(
        &project,
        &[
            Edit::Combine {
                how: How::Subtract,
                objects: vec![inner, tiny],
                keep_tools: false,
            },
            block([30.0, 0.0, 0.0], [5.0; 3]),
        ],
    );
    let objects = project
        .scene
        .objects
        .iter()
        .map(|object| object.id)
        .collect();
    let all = Edit::Combine {
        how: How::Join,
        objects,
        keep_tools: false,
    };
    // Joined, the loose block is still a separate piece inside.
    let one = after(&project, &[all]);
    assert_eq!(volumes(&one), [7000.0 + 208.0 + 125.0]);
    let apart = after(&one, &[Edit::Split { object: 1 }]);
    let mut found = volumes(&apart);
    found.sort_by(f64::total_cmp);
    assert_eq!(found, [125.0, 208.0, 7000.0]);
    assert!(
        apart
            .scene
            .objects
            .iter()
            .all(|object| object.report.volume.is_some())
    );
}

#[test]
fn any_number_of_pieces_can_go_at_once() {
    let dots = Edit::AddPicture {
        rows: (0..20)
            .map(|row| if row % 2 == 0 { "10" } else { "00" }.repeat(20))
            .collect(),
        put: Blocks {
            onto: None,
            sink: false,
            at: [0.0; 3],
            size: 1.5,
            depth: 2.0,
            name: None,
            plate: None,
        },
    };
    let dots = after(&Project::empty(), &[dots]);
    assert_eq!(dots.scene.objects[0].report.components, 200);
    let remove = |pieces: Vec<u32>| Edit::RemovePieces { object: 1, pieces };
    let one = after(&dots, &[remove((0..200).filter(|n| *n != 77).collect())]);
    assert_eq!(one.scene.objects[0].report.components, 1);
    for (pieces, reason) in [
        ((0..200).collect(), "remove everything"),
        (vec![200], "Pick the pieces"),
        (vec![3, 3], "Pick the pieces"),
        (Vec::new(), "Pick the pieces"),
    ] {
        let error = dots.change(&remove(pieces)).map(|_| ()).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

#[test]
fn paint_stays_on_triangles_that_are_still_there() {
    let mut project = Project::from_model("two-cubes.stl");
    let mut files = project.files.clone();
    let object = &mut project.scene.objects[0];
    object.printable = true;
    // One painted triangle on each cube, and different colours on every corner of one.
    object.corner_colours = [(3, [[1, 0, 0, 255], [2, 0, 0, 255], [3, 0, 0, 255]])].into();
    object.vendor_paint = [(20, [("paint_color".to_owned(), "4".to_owned())].into())].into();
    let id = object.id;
    let mesh = files.find(&object.mesh).unwrap();
    let place = |mesh: &Mesh, triangle: usize| mesh.corners().nth(triangle).unwrap();
    let painted = place(&mesh, 3);
    // Each triangle's picture place is its own number.
    let corners: Vec<u8> = (0..24u32)
        .flat_map(|triangle| [triangle as f32; 6])
        .flat_map(f32::to_le_bytes)
        .collect();
    use studio_edit::Workshop as _;
    let corners = files.add_bytes(corners).unwrap();
    object.texture = Some(studio_scene::Texture {
        image: "picture".to_owned(),
        corners,
        sampler: Default::default(),
    });
    project.files = files;

    let (split, notes) = project.change(&Edit::Split { object: id }).unwrap();
    assert_eq!(notes, [""; 0]);
    let [first, second] = &split.scene.objects[..] else {
        panic!("two cubes");
    };
    let (face, colours) = first.corner_colours.first_key_value().unwrap();
    assert_eq!(colours[2], [3, 0, 0, 255]);
    let mut files = split.files.clone();
    let now = place(&files.mesh(&first.mesh).unwrap(), *face as usize);
    assert_eq!(now, painted);
    assert!(first.vendor_paint.is_empty() && second.corner_colours.is_empty());
    assert_eq!(second.vendor_paint.len(), 1);
    let picture = files
        .bytes(&second.texture.as_ref().unwrap().corners)
        .unwrap();
    assert_eq!(picture.len(), 12 * 24);
    let (face, _) = second.vendor_paint.first_key_value().unwrap();
    let at = *face as usize * 24;
    assert_eq!(picture[at..at + 4], 20f32.to_le_bytes());

    // Cutting makes new triangles, so there the paint is lost, and counted. It's said once, even
    // if both halves are kept.
    for keep in [Side::Back, Side::Both] {
        let cut = Edit::Cut {
            object: id,
            point: [0.0, 0.0, 0.5],
            direction: [0.0, 0.0, 1.0],
            keep,
        };
        let (cut, notes) = project.change(&cut).unwrap();
        for object in &cut.scene.objects {
            let lost = object.lost_paint;
            assert_eq!((lost.filaments, lost.colours, lost.vendor), (0, 1, 1));
            assert!(object.corner_colours.is_empty() && object.texture.is_none());
        }
        assert_eq!(
            notes,
            [
                "Paint on 2 triangles was lost, because the shape under it changed.",
                "The picture on it was lost.",
            ]
        );
    }

    // Joining to a plain part loses the paint of the painted one too.
    let mut project = after(&project, &[block([0.0, 0.0, 0.5], [3.0; 3])]);
    let plain = project.scene.objects[1].id;
    project.scene.objects[0].filament = project.scene.objects[1].filament;
    let join = Edit::Combine {
        how: How::Join,
        objects: vec![plain, id],
        keep_tools: false,
    };
    let (joined, notes) = project.change(&join).unwrap();
    assert_eq!(joined.scene.objects[0].lost_paint.total(), 2);
    let last = notes.last().unwrap();
    assert_eq!(
        last,
        "Paint on 2 triangles of the other parts isn't on the result."
    );
}

/// A cube with one or two triangles missing, and a picture. Filling the hole carries the picture
/// on, whether it's one piece all around or each side has its own part of it.
#[test]
fn filling_a_hole_keeps_the_picture() {
    use studio_edit::Workshop as _;
    // One picture that lies across the whole cube.
    let across = |_: usize, [x, y, z]: [f32; 3]| [x + 0.25 * z, y + 0.5 * z];
    // Six pictures next to each other. Nothing fits along the edges between them.
    let apart = |side: usize, [x, y, z]: [f32; 3]| {
        let flat = [[y, z], [z, x], [x, y]][side % 3];
        [side as f32 * 0.16 + flat[0] * 0.15, 0.05 + flat[1] * 0.9]
    };
    let side_of = |corners: [[f32; 3]; 3]| {
        let same = |axis: usize| {
            corners
                .iter()
                .all(|corner| corner[axis] == corners[0][axis])
        };
        let axis = (0..3).find(|axis| same(*axis)).unwrap();
        axis + if corners[0][axis] > 0.5 { 3 } else { 0 }
    };
    type Lay<'a> = &'a dyn Fn(usize, [f32; 3]) -> [f32; 2];
    let places = |mesh: &Mesh, lay: Lay<'_>| -> Vec<f32> {
        let triangle = |corners: [[f32; 3]; 3]| {
            let side = side_of(corners);
            corners.map(|corner| lay(side, corner))
        };
        mesh.corners().flat_map(triangle).flatten().collect()
    };
    let whole = Project::from_model("cube-binary.stl");
    let cube = whole.files.find(&whole.scene.objects[0].mesh).unwrap();
    let lays: [(&str, Lay<'_>); 2] = [("across", &across), ("apart", &apart)];
    for (name, lay) in lays {
        for missing in (0..12).map(|n| vec![n]).chain([vec![0, 1], vec![6, 7]]) {
            let left: Vec<u32> = (0..12).filter(|n| !missing.contains(n)).collect();
            let mesh = cube.only(&left).unwrap();
            let mut project = whole.clone();
            let mut files = project.files.clone();
            let object = &mut project.scene.objects[0];
            let bytes = places(&mesh, lay).into_iter().flat_map(f32::to_le_bytes);
            object.texture = Some(studio_scene::Texture {
                image: "picture".to_owned(),
                corners: files.add_bytes(bytes.collect()).unwrap(),
                sampler: Default::default(),
            });
            object.report = mesh.report();
            object.mesh = files.add_mesh(mesh).unwrap();
            project.files = files;
            let repair = Edit::Repair {
                object: object.id,
                fix_normals: true,
                fill_small_holes: true,
                smallest_piece: 1,
            };
            let (repaired, notes) = project.change(&repair).unwrap();
            let added = missing.len();
            let note = format!("Triangles removed: 0. Added: {added}. Turned the right way: 0.");
            assert_eq!(notes, [note]);
            let object = &repaired.scene.objects[0];
            assert!(object.report.watertight, "{name} {missing:?}");
            let mut files = repaired.files.clone();
            let mesh = files.mesh(&object.mesh).unwrap();
            let bytes = files
                .bytes(&object.texture.as_ref().unwrap().corners)
                .unwrap();
            let found = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b));
            // A whole side that's gone has only other sides next to it, so its picture is theirs.
            if name == "apart" && added == 2 {
                assert_eq!(found.count(), 12 * 6);
                continue;
            }
            for (found, expected) in found.zip(places(&mesh, lay)) {
                assert!((found - expected).abs() < 1e-5, "{name} {missing:?}");
            }
        }
    }
}

/// On a ball no two triangles are quite in line, but its picture has no gaps.
#[test]
fn filling_a_hole_in_a_round_part_leaves_no_seam() {
    use studio_edit::Workshop as _;
    let ball = Edit::Create {
        recipe: Recipe::new(Base::Sphere { diameter: 20.0 }),
        name: None,
        at: [0.0; 3],
        plate: "1".to_owned(),
    };
    let whole = after(&Project::empty(), &[ball]);
    let ball = whole.files.find(&whole.scene.objects[0].mesh).unwrap();
    // Like a map with the pole in the middle.
    let place = |[x, y, z]: [f32; 3]| {
        let down = ((z - 10.0) / 10.0).clamp(-1.0, 1.0).acos();
        let out = x.hypot(y).max(1e-6);
        [0.5 + 0.15 * down * x / out, 0.5 + 0.15 * down * y / out]
    };
    let count = ball.triangles().len() as u32;
    for missing in (0..count).step_by(37) {
        // The map is torn at the other pole, so there's nothing to compare with.
        let corners = ball.corners().nth(missing as usize).unwrap();
        if corners.iter().any(|corner| corner[2] < 3.0) {
            continue;
        }
        let left: Vec<u32> = (0..count).filter(|n| *n != missing).collect();
        let mesh = ball.only(&left).unwrap();
        let mut project = whole.clone();
        let mut files = project.files.clone();
        let bytes = mesh.corners().flatten().flat_map(place);
        let bytes = bytes.flat_map(f32::to_le_bytes).collect();
        let object = &mut project.scene.objects[0];
        object.recipe = None;
        object.texture = Some(studio_scene::Texture {
            image: "picture".to_owned(),
            corners: files.add_bytes(bytes).unwrap(),
            sampler: Default::default(),
        });
        object.report = mesh.report();
        object.mesh = files.add_mesh(mesh).unwrap();
        project.files = files;
        let repair = Edit::Repair {
            object: object.id,
            fix_normals: true,
            fill_small_holes: true,
            smallest_piece: 1,
        };
        let repaired = after(&project, &[repair]);
        let object = &repaired.scene.objects[0];
        let mut files = repaired.files.clone();
        let mesh = files.mesh(&object.mesh).unwrap();
        let places = &object.texture.as_ref().unwrap().corners;
        let bytes = files.bytes(places).unwrap();
        let new = bytes[bytes.len() - 24..].as_chunks::<4>().0.iter();
        let new: Vec<f32> = new.map(|bytes| f32::from_le_bytes(*bytes)).collect();
        let corners = mesh.corners().last().unwrap();
        assert_eq!(new, corners.map(place).concat(), "{missing}");
    }
}

#[test]
fn a_part_takes_sixteen_rows_of_holes_or_edges() {
    let hole = |number: usize| Holes {
        start: [2.0 + 2.2 * number as f64, 5.0, 10.0],
        direction: [0.0, 0.0, -1.0],
        diameter: 1.0,
        depth: 10.0,
        count: 1,
        step: [0.0; 3],
    };
    let recipe = |holes: usize, edges: bool| Recipe {
        base: Base::Block {
            width: 40.0,
            depth: 10.0,
            height: 10.0,
        },
        edges: edges.then_some(Edges {
            kind: EdgeKind::Bevel,
            size: 1.0,
        }),
        holes: (0..holes).map(hole).collect(),
    };
    for (holes, edges, fits) in [
        (16, false, true),
        (17, false, false),
        (15, true, true),
        (16, true, false),
    ] {
        let recipe = recipe(holes, edges);
        assert_eq!(recipe.check().is_ok(), fits, "{holes} {edges}");
        assert!(!recipe.takes_more_holes());
        let create = Edit::Create {
            recipe,
            name: None,
            at: [0.0; 3],
            plate: "1".to_owned(),
        };
        assert_eq!(Project::empty().change(&create).is_ok(), fits);
    }
    assert!(recipe(15, false).takes_more_holes() && recipe(14, true).takes_more_holes());
}

#[test]
fn it_says_when_a_part_stops_being_exact() {
    let project = Project::from_model("solid-bounds-cylinder.step");
    let object = project.scene.objects[0].id;
    let bounds = project.scene.objects[0].bounds;
    let middle = [0, 1, 2].map(|axis| f64::midpoint(bounds.min[axis], bounds.max[axis]));
    let cut = Edit::Cut {
        object,
        point: middle,
        direction: [1.0, 0.0, 0.0],
        keep: Side::Both,
    };
    let (cut, notes) = project.change(&cut).unwrap();
    assert!(cut.scene.objects.iter().all(|part| part.solid.is_none()));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("not an exact CAD shape"));
    // A drilled hole can be exact, so there's nothing to say.
    let drill = Edit::Drill {
        object,
        start: [middle[0], middle[1], bounds.max[2]],
        direction: [0.0, 0.0, -1.0],
        diameter: 5.0,
        depth: 10.0,
    };
    let (drilled, notes) = project.change(&drill).unwrap();
    assert!(drilled.scene.objects[0].solid.is_some());
    assert_eq!(notes, [""; 0]);
}

#[test]
fn a_repair_turns_the_colours_of_a_triangle_along_with_it() {
    let mut project = Project::from_model("cube-one-face-reversed.stl");
    let object = &mut project.scene.objects[0];
    let id = object.id;
    // The first triangle is the one that faces the wrong way.
    let colours = [[1, 0, 0, 255], [2, 0, 0, 255], [3, 0, 0, 255]];
    object.corner_colours = [(0, colours), (5, colours)].into();
    let repair = Edit::Repair {
        object: id,
        fix_normals: true,
        fill_small_holes: false,
        smallest_piece: 1,
    };
    let before = project.files.find(&project.scene.objects[0].mesh).unwrap();
    let (repaired, notes) = project.change(&repair).unwrap();
    assert_eq!(
        notes,
        ["Triangles removed: 0. Added: 0. Turned the right way: 1."]
    );
    let object = &repaired.scene.objects[0];
    let after = repaired.files.find(&object.mesh).unwrap();
    // Every corner still has the colour it had.
    for face in [0, 5] {
        let old = before.corners().nth(face).unwrap();
        let new = after.corners().nth(face).unwrap();
        for (corner, colour) in new.iter().zip(object.corner_colours[&(face as u32)]) {
            let position = old.iter().position(|old| old == corner).unwrap();
            assert_eq!(colour, colours[position]);
        }
    }
    let (_, notes) = repaired.change(&repair).unwrap();
    assert_eq!(notes, ["Nothing needed repairing."]);
}

/// In Python, drilling such a part turns it into a plain mesh.
#[test]
fn drilling_a_part_made_from_dimensions_keeps_the_dimensions() {
    let turned = [
        block([0.0; 3], [40.0, 30.0, 10.0]),
        Edit::Turn {
            objects: vec![1],
            degrees: [0.0, 0.0, 90.0],
            around: None,
        },
        Edit::Scale {
            objects: vec![1],
            factors: [2.0; 3],
            around: None,
        },
    ];
    let project = after(&Project::empty(), &turned);
    let bounds = project.scene.objects[0].bounds;
    let drill = Edit::Drill {
        object: 1,
        // Through the middle of what's now an 60 × 80 × 20 mm block.
        start: [
            (bounds.min[0] + bounds.max[0]) / 2.0,
            (bounds.min[1] + bounds.max[1]) / 2.0,
            bounds.max[2] + 1.0,
        ],
        direction: [0.0, 0.0, -5.0],
        diameter: 8.0,
        depth: 30.0,
    };
    let drilled = after(&project, std::slice::from_ref(&drill));
    let object = &drilled.scene.objects[0];
    let recipe = object.recipe.clone().unwrap();
    let hole = recipe.holes[0];
    assert!((hole.diameter - 4.0).abs() < 1e-9 && (hole.depth - 15.0).abs() < 1e-9);
    assert!((hole.start[0] - 20.0).abs() < 1e-9 && (hole.start[1] - 15.0).abs() < 1e-9);
    let circle = 64.0 / 2.0 * (std::f64::consts::TAU / 64.0).sin() * 16.0;
    let expected = 96_000.0 - circle * 20.0;
    assert!(
        (volumes(&drilled)[0] - expected).abs() < 0.01,
        "{:?}",
        volumes(&drilled)
    );
    // The hole is still there after making it wider.
    let mut wider = recipe;
    wider.base = Base::Block {
        width: 50.0,
        depth: 30.0,
        height: 10.0,
    };
    let reshape = Edit::Reshape {
        object: 1,
        recipe: wider,
    };
    let wide = after(&drilled, &[reshape]);
    assert!((volumes(&wide)[0] - (120_000.0 - circle * 20.0)).abs() < 0.01);

    // Stretched unevenly, a round hole wouldn't be round on the part, so it becomes a mesh.
    let stretch = Edit::Scale {
        objects: vec![1],
        factors: [1.0, 1.0, 1.5],
        around: None,
    };
    let baked = after(&project, &[stretch, drill]);
    assert!(baked.scene.objects[0].recipe.is_none());
}

#[test]
fn joining_says_which_filament_is_left_and_keeps_to_one_plate() {
    let mut project = after(
        &Project::empty(),
        &[block([0.0; 3], [10.0; 3]), block([5.0; 3], [10.0; 3])],
    );
    project.scene = {
        let mut scene = project.scene.clone();
        scene.filaments = studio_scene::Scene::<String>::blank().filaments;
        scene.objects[1].filament = Some(1);
        scene
    };
    let join = |keep_tools| Edit::Combine {
        how: How::Join,
        objects: vec![1, 2],
        keep_tools,
    };
    let (joined, notes) = project.change(&join(false)).unwrap();
    assert_eq!(volumes(&joined), [1875.0]);
    assert_eq!(
        notes,
        [
            "Its dimensions can't be changed any more after this. Undo brings them back.",
            "All of it uses the filament of Block now.",
        ]
    );
    assert_eq!(after(&project, &[join(true)]).scene.objects.len(), 2);

    let apart = after(
        &project,
        &[
            Edit::AddPlate,
            Edit::MoveToPlate {
                objects: vec![2],
                plate: "2".to_owned(),
            },
        ],
    );
    assert!(apart.change(&join(false)).is_err());
    let mut hidden = project.clone();
    hidden.scene.objects[1].printable = false;
    assert!(hidden.change(&join(false)).is_err());
}

/// The way the app does it: through files in a folder.
#[test]
fn the_helper_does_the_same_from_files() {
    let project = after(&Project::empty(), &[block([0.0; 3], [10.0; 3])]);
    let mut files = project.files.clone();
    use studio_edit::Workshop as _;
    let mesh = files.mesh(&project.scene.objects[0].mesh).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let scene = project
        .scene
        .clone()
        .map_files(|_, _| Ok::<_, ()>(7))
        .unwrap();
    let request = |edit: Edit| EditRequest {
        scene: scene.clone(),
        edit,
    };
    let cut = request(Edit::Several {
        edits: vec![
            Edit::Cut {
                object: 1,
                point: [0.0, 0.0, 4.0],
                direction: [0.0, 0.0, 1.0],
                keep: Side::Both,
            },
            Edit::DropToBed {
                objects: vec![1, 2],
                together: false,
            },
        ],
    });
    assert_eq!(cut.files().into_iter().collect::<Vec<_>>(), [7]);
    // Arranging a plate moves everything that's on it.
    let arrange = request(Edit::Several {
        edits: vec![
            block([0.0; 3], [5.0; 3]),
            Edit::Arrange {
                plate: "1".to_owned(),
                bed: [256.0; 2],
                gap: 6.0,
                margin: 8.0,
            },
        ],
    });
    assert_eq!(arrange.files().into_iter().collect::<Vec<_>>(), [7]);
    let run = |request: &EditRequest| {
        let made = tempfile::tempdir().unwrap();
        let mut output = Output::new(made.path().to_owned());
        let request = serde_json::to_value(request).unwrap();
        (work(request, folder.path(), &mut output), made)
    };
    // The file it needs isn't there. That isn't the edit's fault.
    assert!(matches!(run(&cut).0, Err(Failure::Io(_))));
    fs::write(folder.path().join(input_name(7)), mesh.to_stl()).unwrap();
    let arranged: Edited = serde_json::from_value(run(&arrange).0.unwrap()).unwrap();
    let corners = arranged.scene.objects.iter().map(|o| o.bounds.min);
    let expected = [[8.0, 8.0, 0.0], [24.0, 8.0, 0.0]];
    assert_eq!(corners.collect::<Vec<_>>(), expected);
    let (edited, made) = run(&cut);
    let edited: Edited = serde_json::from_value(edited.unwrap()).unwrap();
    assert_eq!(edited.scene.objects.len(), 2);
    for object in &edited.scene.objects {
        let File::New(name) = &object.mesh else {
            panic!("both shapes are new");
        };
        let bytes = fs::read(made.path().join(name)).unwrap();
        let mesh = Mesh::from_stl(&bytes, studio_mesh::Unit::Millimetre).unwrap();
        assert_eq!(mesh.report(), object.report);
        assert!(
            object.bounds.min[2].abs() < 1e-12,
            "the later step moved it"
        );
    }
    let nothing = request(Edit::Repair {
        object: 1,
        fix_normals: true,
        fill_small_holes: false,
        smallest_piece: 1,
    });
    let Err(Failure::Refused(reason)) = run(&nothing).0 else {
        panic!("a block has nothing to repair");
    };
    assert!(reason.contains("exact"));
    // Files that aren't touched keep their number.
    let rename = request(Edit::Several {
        edits: vec![
            block([50.0, 0.0, 0.0], [1.0; 3]),
            Edit::Rename {
                object: 1,
                name: "Old".to_owned(),
            },
        ],
    });
    let edited: Edited = serde_json::from_value(run(&rename).0.unwrap()).unwrap();
    assert_eq!(edited.scene.objects[0].mesh, File::Saved(7));
}

/// What goes to other CAD programs is the same part as what gets printed.
#[test]
fn every_part_is_the_same_with_exact_surfaces() {
    let hole = |start: [f64; 3], direction: [f64; 3], diameter: f64| Holes {
        start,
        direction,
        diameter,
        depth: 100.0,
        count: 1,
        step: [0.0; 3],
    };
    let mut recipes: Vec<_> = Base::all().into_iter().map(Recipe::new).collect();
    for base in Base::all() {
        let [[left, front], [right, back]] = base.footprint();
        let (x, y) = ((left + right) / 2.0, (front + back) / 2.0);
        let half = base.height() / 2.0;
        let mut recipe = Recipe::new(base);
        if !recipe.takes_more_holes() {
            continue;
        }
        // Two from below, off the middle because some have a hole or a divider there. And one
        // along the front, where all of them have something.
        let mut below = hole([x - 4.0, y + 1.0, -1.0], [0.0, 0.0, 2.0], 3.0);
        (below.count, below.step) = (2, [8.0, 0.5, 0.0]);
        let along = hole([left - 1.0, front + 1.0, half], [1.0, 0.0, 0.0], 1.0);
        recipe.holes = vec![below, along];
        recipes.push(recipe);
    }
    for kind in [EdgeKind::Round, EdgeKind::Bevel] {
        let mut recipe = Recipe::new(Base::Block {
            width: 30.0,
            depth: 20.0,
            height: 10.0,
        });
        recipe.edges = Some(Edges { kind, size: 4.0 });
        recipe.holes = vec![hole([8.0, 10.0, 11.0], [0.0, 0.0, -1.0], 3.0)];
        recipes.push(recipe);
    }
    assert!(recipes.len() > 20);
    for recipe in recipes {
        let failed = |error| panic!("{recipe:?}: {error}");
        let mesh = studio_edit::build(&recipe).unwrap_or_else(failed);
        let solids =
            studio_edit::build_exact(&recipe).unwrap_or_else(|error| panic!("{recipe:?}: {error}"));
        let pieces = if matches!(recipe.base, Base::FitTest { .. }) {
            2
        } else {
            1
        };
        assert_eq!(solids.len(), pieces, "{recipe:?}");
        assert_eq!(mesh.report().components, pieces);
        let volume: f64 = solids.iter().map(studio_cad::Solid::volume).sum();
        // Triangles cut corners, so what's round is a little smaller, and so are round holes. A ball
        // is round both ways.
        let ball = matches!(recipe.base, Base::Sphere { .. });
        let least = if ball { 0.011 } else { 0.006 };
        let printed = mesh.report().volume.unwrap();
        assert!(
            (volume / printed - 1.0).abs() < least,
            "{recipe:?}: {volume}, {printed}"
        );
        let bounds = mesh.bounds();
        for axis in 0..3 {
            let exact = solids.iter().map(|solid| solid.bounds().unwrap());
            let (low, high) = exact.fold((f64::MAX, f64::MIN), |(low, high), exact| {
                (low.min(exact.min[axis]), high.max(exact.max[axis]))
            });
            let near = |a: f64, b: f64| (a - b).abs() < 0.03;
            assert!(
                near(low, bounds.min[axis]) && near(high, bounds.max[axis]),
                "{recipe:?}"
            );
        }
    }
}

#[test]
fn every_kind_of_part_starts_out_buildable_and_impossible_ones_are_refused() {
    let edits: Vec<_> = Base::all()
        .into_iter()
        .map(|base| Edit::Create {
            recipe: Recipe::new(base),
            name: None,
            at: [0.0; 3],
            plate: "1".to_owned(),
        })
        .collect();
    let all = after(&Project::empty(), &edits);
    assert_eq!(all.scene.objects.len(), 10);
    for object in &all.scene.objects {
        assert!(object.report.volume.is_some(), "{}", object.name);
        assert!(
            object.bounds.min[2].abs() < 1e-9,
            "{} stands on the bed",
            object.name
        );
    }
    let twist = Transform::new([
        [0.0, -1.0, 0.0, 5.0],
        [-1.0, 0.0, 0.0, 6.0],
        [0.0, 0.0, 1.0, 7.0],
    ]);
    assert_eq!(twist.unwrap().uniform_scale(), Some(1.0));
}

/// The surface of an exact ball is closed along a line, and a file with a hole through that line
/// can't be read back. So the line has to be somewhere else, wherever the holes are.
#[test]
fn a_ball_with_holes_survives_a_step_file() {
    let hole = |start: [f64; 3], direction: [f64; 3], diameter: f64, count: u32| Holes {
        start,
        direction,
        diameter,
        depth: 200.0,
        count,
        step: [7.0, 0.0, 0.0],
    };
    let (up, right) = ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
    let mut balls = Vec::new();
    for diameter in [10.0, 17.3, 40.0] {
        let r = diameter / 2.0;
        // Straight down through the poles, beside them, and all along where the line is at first.
        for (x, y) in [
            (0.0, 0.0),
            (0.0, 0.1),
            (0.3, 0.0),
            (0.6, 0.0),
            (-0.6, 0.0),
            (0.4, 0.4),
        ] {
            let start = [x * r, y * r, -10.0];
            balls.push((diameter, vec![hole(start, up, 0.2 * r, 1)]));
        }
        for z in [0.5, 1.0, 1.5] {
            balls.push((
                diameter,
                vec![hole([-100.0, 0.0, z * r], right, 0.3 * r, 1)],
            ));
        }
        // Two at once, and one that only takes off a side.
        balls.push((
            diameter,
            vec![
                hole([0.0, 0.0, -10.0], up, 0.4 * r, 1),
                hole([-100.0, 0.0, r], right, 0.4 * r, 1),
            ],
        ));
        balls.push((diameter, vec![hole([r, 0.0, -10.0], up, r, 1)]));
    }
    balls.push((60.0, vec![hole([-21.0, 3.0, -10.0], up, 3.0, 7)]));
    let count = balls.len();
    for (diameter, holes) in balls {
        let recipe = Recipe {
            base: Base::Sphere { diameter },
            edges: None,
            holes,
        };
        let name = format!("{recipe:?}");
        let made = studio_edit::build_exact(&recipe).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mesh = studio_edit::build(&recipe)
            .unwrap()
            .report()
            .volume
            .unwrap();
        let file = studio_cad::Solid::all_to_step(&made).unwrap();
        let back = studio_cad::Solid::from_step(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(back.len(), made.len(), "{name}");
        for (back, made) in back.iter().zip(&made) {
            let (back, made) = (back.volume(), made.volume());
            assert!((back / made - 1.0).abs() < 1e-5, "{name}: {back} {made}");
        }
        // It has its hole, and it's in the same place: the triangles only cut corners.
        let volume: f64 = made.iter().map(studio_cad::Solid::volume).sum();
        assert!(
            (0.0..0.02).contains(&(volume / mesh - 1.0)),
            "{name}: {volume} {mesh}"
        );
        let bounds = made[0].bounds().unwrap();
        assert!(
            bounds.min[2] > -1e-6 && bounds.max[2] < diameter + 1e-6,
            "{name}"
        );
    }
    assert!(count > 30);
}
