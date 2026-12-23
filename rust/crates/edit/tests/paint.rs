//! Filaments and paint.

mod common;

use common::{Project, numbers, tidy};
use serde_json::{Value, json};
use studio_edit::{Edit, Paint, Side, Stroke, record};
use studio_mesh::Colour;
use studio_reference::{Answer, Step, chains, differences};
use studio_scene::{Filament, Force};

/// Reads `#RRGGBB`, with or without how solid it is.
fn colour(text: &str) -> Option<Colour> {
    let digits = text.strip_prefix('#')?;
    let part = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    let solid = if digits.len() == 6 { 255 } else { part(6)? };
    Some([part(0)?, part(2)?, part(4)?, solid])
}

fn as_edit(step: &Step, project: &Project) -> Option<Edit> {
    let settings = &step.parameters;
    let objects = project.ids(&step.objects);
    // Recorded steps give a filament's place in the list.
    let filaments = &project.scene.filaments;
    let known = |value: &Value| {
        let place = value.as_u64()? as usize;
        Some(filaments.get(place).map_or(9999, |filament| filament.id))
    };
    let palette = || -> Option<Vec<u32>> {
        settings["filamentIds"]
            .as_array()?
            .iter()
            .map(known)
            .collect()
    };
    let yes = |key: &str| settings[key].as_bool().unwrap_or(false);
    let one = || match objects[..] {
        [object] => Some(object),
        _ => None,
    };
    Some(match step.operation.as_str() {
        "upsertFilament" => {
            let colour = colour(settings["color"].as_str()?)?;
            let material = settings["material"].as_str()?.to_owned();
            let name = settings["name"].as_str().map(str::to_owned);
            match known(&settings["filamentId"]) {
                None => Edit::AddFilament {
                    material,
                    name,
                    colour,
                },
                Some(id) => {
                    let old = filaments.iter().find(|filament| filament.id == id)?;
                    Edit::ChangeFilament {
                        filament: Filament {
                            id,
                            material,
                            name: name.or_else(|| old.name.clone()),
                            colour,
                        },
                    }
                }
            }
        }
        "assignFilament" => Edit::Assign {
            objects,
            filament: match &settings["filamentId"] {
                Value::Null => None,
                place => Some(known(place)?),
            },
        },
        "paintFaces" => {
            let force = || match settings["value"].as_str()? {
                "enforce" => Some(Force::Enforce),
                _ => Some(Force::Block),
            };
            let paint = match (settings["layer"].as_str()?, yes("clear")) {
                ("filament", false) => Paint::Filament(known(&settings["filamentId"])?),
                ("filament", true) => Paint::NoFilament,
                ("support", false) => Paint::Support(force()?),
                ("support", true) => Paint::NoSupport,
                (_, false) => Paint::Seam(force()?),
                (_, true) => Paint::NoSeam,
            };
            Edit::Paint {
                object: one()?,
                strokes: vec![Stroke {
                    paint,
                    triangles: step.faces.clone(),
                }],
            }
        }
        "reducePalette" => Edit::ReduceFilaments {
            objects,
            filaments: palette()?,
            use_colours: yes("mapDisplayColors"),
            change_material: yes("allowMaterialChange"),
        },
        "mapTexturePalette" => Edit::PaintFromPicture {
            object: one()?,
            filaments: palette()?,
        },
        "discardUnresolvedAnnotations" => Edit::ForgetLostPaint { objects },
        "planeCut" => Edit::Cut {
            object: one()?,
            point: numbers(&settings["point"]),
            direction: numbers(&settings["normal"]),
            keep: match settings["keep"].as_str() {
                Some("positive") => Side::Front,
                Some("negative") => Side::Back,
                _ => Side::Both,
            },
        },
        other => panic!("unknown operation {other}"),
    })
}

#[test]
fn every_recorded_filament_change_matches_python() {
    let (mut made, mut refused) = (0, 0);
    for chain in chains().unwrap() {
        if !["painting", "display-colours", "pictures"].contains(&chain.name.as_str()) {
            continue;
        }
        let mut project = Project::from_model(chain.model.as_deref().unwrap());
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
                    let found = differences(&tidy(scene.clone()), &project.describe(), 1e-9);
                    assert_eq!(found, [""; 0], "{name}");
                    made += 1;
                }
            }
        }
    }
    assert_eq!((made, refused), (36, 18));
}

fn filament(id: u32, material: &str, colour: [u8; 3]) -> Filament {
    let [red, green, blue] = colour;
    Filament {
        id,
        material: material.to_owned(),
        name: None,
        colour: [red, green, blue, 255],
    }
}

fn add(material: &str, colour: [u8; 3]) -> Edit {
    let [red, green, blue] = colour;
    Edit::AddFilament {
        material: material.to_owned(),
        name: None,
        colour: [red, green, blue, 7],
    }
}

fn after(project: &Project, edits: &[Edit]) -> Project {
    edits.iter().fold(project.clone(), |project, edit| {
        let changed = project.change(edit);
        changed
            .unwrap_or_else(|error| panic!("{edit:?}: {error}"))
            .0
    })
}

fn why(project: &Project, edit: &Edit) -> String {
    let refused = project.change(edit).map(|_| ()).unwrap_err();
    refused.to_string()
}

#[test]
fn a_filament_can_only_go_when_nothing_uses_it() {
    let project = after(
        &Project::from_model("cube-binary.stl"),
        &[add(" PLA ", [1, 2, 3]), add("PETG", [4, 5, 6])],
    );
    assert_eq!(
        project.scene.filaments,
        [
            filament(1, "PLA", [1, 2, 3]),
            filament(2, "PETG", [4, 5, 6])
        ]
    );
    // Some spaces only look like one, and some letters don't show at all.
    let odd = after(&project, &[add("PLA\u{a0}Silk\u{200b}", [0; 3])]);
    assert_eq!(odd.scene.filaments[2].material, "PLA Silk");
    assert_eq!(odd.scene.filaments[2].family(), Some("PLA"));
    let object = project.scene.objects[0].id;
    let paint = |paint| Edit::Paint {
        object,
        strokes: vec![Stroke {
            paint,
            triangles: vec![3],
        }],
    };
    let remove = |filament| Edit::RemoveFilament { filament };
    let assign = |filament| Edit::Assign {
        objects: vec![object],
        filament,
    };
    let used = after(&project, &[assign(Some(1)), paint(Paint::Filament(2))]);
    for filament in [1, 2] {
        assert!(why(&used, &remove(filament)).contains("still uses"));
    }
    let free = after(&used, &[assign(None), paint(Paint::NoFilament)]);
    let left = after(&free, &[remove(1)]);
    assert_eq!(left.scene.filaments, [filament(2, "PETG", [4, 5, 6])]);
    // The number isn't used again while a later one exists.
    let more = after(&left, &[add("ABS", [7, 8, 9])]);
    assert_eq!(more.scene.filaments[1].id, 3);
    assert!(why(&left, &remove(1)).contains("isn't there"));
    for material in ["", "  ", "\u{200b}", "PLA\u{7}", &"x".repeat(121)] {
        assert!(why(&project, &add(material, [0; 3])).contains("material"));
    }
}

#[test]
fn several_colours_go_on_in_one_edit_and_the_last_one_wins() {
    let project = after(
        &Project::from_model("cube-binary.stl"),
        &[add("PLA", [255, 0, 0]), add("PLA", [0, 0, 255])],
    );
    let object = project.scene.objects[0].id;
    let stroke = |paint, triangles: &[u32]| Stroke {
        paint,
        triangles: triangles.to_vec(),
    };
    let edit = Edit::Paint {
        object,
        strokes: vec![
            stroke(Paint::Filament(1), &[0, 1, 2, 3]),
            stroke(Paint::Filament(2), &[2, 5]),
            stroke(Paint::NoFilament, &[3]),
            stroke(Paint::Support(Force::Block), &[2]),
        ],
    };
    let (painted, notes) = project.change(&edit).unwrap();
    let part = &painted.scene.objects[0];
    let filaments: Vec<_> = part.face_filaments.clone().into_iter().collect();
    assert_eq!(filaments, [(0, 1), (1, 1), (2, 2), (5, 2)]);
    assert_eq!((part.paint().supports, part.painted()), (1, 5));
    assert_eq!(notes.len(), 1, "{notes:?}");

    // The list of versions doesn't need to know which triangles.
    let saved = record(&Edit::Several { edits: vec![edit] });
    assert_eq!(
        saved["edit"]["edits"][0]["strokes"][1],
        json!({ "paint": { "filament": 2 }, "triangles": [] })
    );
    assert_eq!(
        saved["edit"]["edits"][0]["strokes"][2]["paint"],
        "no_filament"
    );
    let read: Edit = serde_json::from_value(saved["edit"].clone()).unwrap();
    assert_eq!(read.summary(), "Painted an object");

    let nothing = Edit::Paint {
        object,
        strokes: vec![stroke(Paint::NoSeam, &[])],
    };
    assert!(why(&project, &nothing).contains("Paint something"));
    let missing = Edit::Paint {
        object,
        strokes: vec![stroke(Paint::Seam(Force::Block), &[12])],
    };
    assert!(why(&project, &missing).contains("isn't there"));
}

#[test]
fn another_material_is_only_used_if_that_was_allowed_and_then_it_is_said() {
    let project = after(
        &Project::from_model("cube-binary.stl"),
        &[
            add("PETG", [250, 0, 0]),
            add("PLA", [255, 0, 0]),
            add("petg", [0, 0, 255]),
        ],
    );
    let object = project.scene.objects[0].id;
    let project = after(
        &project,
        &[Edit::Assign {
            objects: vec![object],
            filament: Some(1),
        }],
    );
    let reduce = |change_material| Edit::ReduceFilaments {
        objects: vec![object],
        filaments: vec![2, 3],
        use_colours: false,
        change_material,
    };
    // Blue is far off, but it's the same material.
    let (same, notes) = project.change(&reduce(false)).unwrap();
    assert_eq!((same.scene.objects[0].filament, notes.len()), (Some(3), 0));
    let (closest, notes) = project.change(&reduce(true)).unwrap();
    assert_eq!(closest.scene.objects[0].filament, Some(2));
    assert_eq!(notes, ["What was PETG becomes PLA, another material."]);
}

#[test]
fn painting_from_a_picture_says_how_much_it_did() {
    let project = after(
        &Project::from_model("textured.glb"),
        &[add("PLA", [224, 32, 32]), add("PLA", [32, 64, 208])],
    );
    let object = project.scene.objects[2].id;
    let edit = Edit::PaintFromPicture {
        object,
        filaments: vec![1, 2],
    };
    assert!(edit.needs_helper());
    let (painted, notes) = project.change(&edit).unwrap();
    let count = painted.scene.objects[2].face_filaments.len();
    assert_eq!(
        notes[0],
        format!("{count} of 288 triangles got a filament from the picture.")
    );
    assert_eq!(
        notes[1],
        format!(
            "{} were left alone, because the picture has several colours there.",
            288 - count
        )
    );
    // The picture stays, for another try.
    assert!(painted.scene.objects[2].texture.is_some());
    let plain = Project::from_model("cube-binary.stl");
    let plain = after(&plain, &[add("PLA", [0; 3])]);
    let edit = Edit::PaintFromPicture {
        object: plain.scene.objects[0].id,
        filaments: vec![1],
    };
    assert!(why(&plain, &edit).contains("no picture"));
}
