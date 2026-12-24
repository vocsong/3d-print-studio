mod common;

use common::{Project, numbers, tidy};
use serde_json::json;
use studio_edit::{Axis, Edit, EditError, apply};
use studio_mesh::Transform;
use studio_reference::{Answer, Step, chains, differences};

fn change(project: &Project, edit: &Edit) -> Result<Project, EditError> {
    let scene = apply(&project.scene, edit, &|file| project.files.find(file))?;
    Ok(Project {
        scene,
        files: project.files.clone(),
    })
}

/// Python's operation as an edit, or `None` if it can't even be written down in Rust.
fn as_edit(step: &Step, project: &Project) -> Option<Edit> {
    let settings = &step.parameters;
    let objects = project.ids(&step.objects);
    let around = settings.get("pivot").map(numbers);
    Some(match step.operation.as_str() {
        "move" => Edit::Move {
            objects,
            by: numbers(&settings["offset"]),
        },
        "rotate" => Edit::Turn {
            objects,
            degrees: numbers(&settings["degrees"]),
            around,
        },
        "scale" => Edit::Scale {
            objects,
            factors: numbers(&settings["factors"]),
            around,
        },
        "mirror" => Edit::Mirror {
            objects,
            axis: serde_json::from_value(settings["axis"].clone()).unwrap(),
            around,
        },
        "setTransform" => {
            let matrix: [f64; 16] = numbers(&settings["matrix"]);
            let rows = std::array::from_fn(|row| std::array::from_fn(|n| matrix[4 * row + n]));
            Edit::Place {
                object: objects[0],
                transform: Transform::new(rows).ok()?,
            }
        }
        "center" => Edit::Centre {
            objects,
            at: settings.get("point").map_or([0.0; 2], numbers),
        },
        "dropToBed" => Edit::DropToBed {
            objects,
            together: false,
        },
        "arrange" => {
            let plates = &project.scene.plates;
            let plate = plates
                .iter()
                .find(|plate| plate.objects.contains(&objects[0]));
            let plate = plate.unwrap();
            // Python wants every object on the plate to be chosen. Rust takes the plate itself.
            if plate.objects.len() != objects.len()
                || !objects.iter().all(|object| plate.objects.contains(object))
            {
                return None;
            }
            let space = |key: &str| {
                settings
                    .get(key)
                    .map_or(2.0, |value| value.as_f64().unwrap())
            };
            Edit::Arrange {
                plate: plate.id.clone(),
                bed: numbers(&settings["bedSize"]),
                gap: space("spacing"),
                margin: space("margin"),
            }
        }
        "duplicate" => {
            let copy = Edit::Duplicate {
                objects,
                by: settings.get("offset").map_or([10.0, 10.0, 0.0], numbers),
                plate: settings
                    .get("plateId")
                    .map(|id| id.as_str().unwrap().to_owned()),
            };
            match settings.get("name") {
                None => copy,
                Some(name) => {
                    let ids = project.scene.objects.iter().map(|object| object.id);
                    let rename = Edit::Rename {
                        object: ids.max().unwrap() + 1,
                        name: name.as_str().unwrap().to_owned(),
                    };
                    Edit::Several {
                        edits: vec![copy, rename],
                    }
                }
            }
        }
        "delete" => Edit::Delete { objects },
        other => panic!("unknown operation {other}"),
    })
}

#[test]
fn every_recorded_placement_matches_python() {
    let (mut made, mut refused) = (0, 0);
    for chain in chains().unwrap() {
        if !["placing", "plates"].contains(&chain.name.as_str()) {
            continue;
        }
        let mut project = Project::from_model(chain.model.as_deref().unwrap());
        for (number, step) in chain.steps.iter().enumerate() {
            let name = format!("{} step {number}, {}", chain.name, step.operation);
            let edit = as_edit(step, &project);
            let result = edit.map(|edit| change(&project, &edit));
            match &step.answer {
                Answer::Refused(reason) => {
                    let ok = matches!(result, Some(Ok(_)));
                    assert!(!ok, "{name}: Python refused it: {reason}");
                    refused += 1;
                }
                Answer::Scene(scene) => {
                    project = result
                        .unwrap()
                        .unwrap_or_else(|error| panic!("{name}: {error}"));
                    let found = differences(&tidy(scene.clone()), &project.describe(), 1e-9);
                    assert_eq!(found, [""; 0], "{name}");
                    made += 1;
                }
            }
        }
    }
    assert_eq!((made, refused), (23, 12));
}

#[test]
fn plates_can_be_added_named_filled_and_removed() {
    let start = Project::from_model("overlapping-parts.3mf");
    let ids = start.ids(&[0, 1, 2]);
    let plate = |id: &str| id.to_owned();
    let project = change(&start, &Edit::AddPlate).unwrap();
    let project = change(
        &project,
        &Edit::MoveToPlate {
            objects: vec![ids[2], ids[0]],
            plate: plate("2"),
        },
    );
    let project = project.unwrap();
    let on = |project: &Project| -> Vec<Vec<u32>> {
        let plates = project.scene.plates.iter();
        plates.map(|plate| plate.objects.clone()).collect()
    };
    assert_eq!(on(&project), [vec![ids[1]], vec![ids[2], ids[0]]]);
    // Moving to the plate they're already on only changes the order.
    let again = Edit::MoveToPlate {
        objects: vec![ids[2]],
        plate: plate("2"),
    };
    assert_eq!(on(&change(&project, &again).unwrap())[1], [ids[0], ids[2]]);

    let rename = |name: &str| Edit::RenamePlate {
        plate: plate("2"),
        name: name.to_owned(),
    };
    let named = change(&project, &rename(" Lids\u{7} ")).unwrap();
    assert_eq!(named.scene.plates[1].name.as_deref(), Some("Lids"));
    assert!(change(&project, &rename(" \n ")).is_err());

    let remove = |id: &str| Edit::RemovePlate { plate: plate(id) };
    assert!(change(&project, &remove("2")).is_err(), "it isn't empty");
    assert!(
        change(&project, &remove("3")).is_err(),
        "there's no such plate"
    );
    let emptied = change(
        &project,
        &Edit::MoveToPlate {
            objects: ids.clone(),
            plate: plate("2"),
        },
    );
    let left = change(&emptied.unwrap(), &remove("1")).unwrap();
    assert_eq!(on(&left), std::slice::from_ref(&ids));
    let nothing = change(&left, &Edit::Delete { objects: ids });
    assert!(
        change(&nothing.unwrap(), &remove("2")).is_err(),
        "it's the last one"
    );
    // A number that's free again is used again.
    assert_eq!(
        change(&left, &Edit::AddPlate).unwrap().scene.plates[1].id,
        "1"
    );
}

#[test]
fn several_edits_happen_together_or_not_at_all() {
    let start = Project::from_model("cube-binary.stl");
    let objects = start.ids(&[0]);
    let turn = Edit::Turn {
        objects: objects.clone(),
        degrees: [45.0, 0.0, 0.0],
        around: None,
    };
    let drop = Edit::DropToBed {
        objects: objects.clone(),
        together: false,
    };
    let both = Edit::Several {
        edits: vec![turn.clone(), drop],
    };
    let turned = change(&start, &both).unwrap();
    let bounds = turned.scene.objects[0].bounds;
    assert!(bounds.min[2].abs() < 1e-12);
    assert!((bounds.max[2] - 2f64.sqrt()).abs() < 1e-7);
    assert_eq!(both.summary(), "Turned an object");

    let missing = Edit::Delete { objects: vec![99] };
    for edits in [
        vec![],
        vec![turn.clone(), missing],
        vec![turn.clone(); 33],
        vec![Edit::Several {
            edits: vec![turn.clone()],
        }],
    ] {
        assert!(change(&start, &Edit::Several { edits }).is_err());
    }
    let twice = Edit::Delete {
        objects: vec![objects[0]; 2],
    };
    assert!(change(&start, &twice).is_err());
}

#[test]
fn a_project_has_limits() {
    let mut project = Project::from_model("cube-binary.stl");
    let copy = |objects: Vec<u32>| Edit::Duplicate {
        objects,
        by: [2.0, 0.0, 0.0],
        plate: None,
    };
    for _ in 0..7 {
        let all = project
            .scene
            .objects
            .iter()
            .map(|object| object.id)
            .collect();
        project = change(&project, &copy(all)).unwrap();
    }
    assert_eq!(project.scene.objects.len(), 128);
    assert!(change(&project, &copy(vec![1])).is_err());
    // A copy of a copy doesn't get an endless name.
    project.scene.objects[0].name = "n".repeat(160);
    let fewer = change(&project, &Edit::Delete { objects: vec![2] }).unwrap();
    let copied = change(&fewer, &copy(vec![1])).unwrap();
    assert_eq!(copied.scene.objects[127].name.len(), 160);
}

/// The saved form of an edit is part of each version, so it mustn't change by accident.
#[test]
fn edits_are_saved_in_a_fixed_form() {
    let mirror = Edit::Mirror {
        objects: vec![3],
        axis: Axis::Y,
        around: None,
    };
    for (edit, saved) in [
        (
            mirror,
            json!({"do": "mirror", "objects": [3], "axis": "y", "around": null}),
        ),
        (
            Edit::DropToBed {
                objects: vec![1],
                together: true,
            },
            json!({"do": "drop_to_bed", "objects": [1], "together": true}),
        ),
        (Edit::AddPlate, json!({"do": "add_plate"})),
    ] {
        assert_eq!(serde_json::to_value(&edit).unwrap(), saved);
        assert_eq!(serde_json::from_value::<Edit>(saved).unwrap(), edit);
    }
    for bad in [
        json!({"do": "explode"}),
        json!({"do": "delete", "objects": [1], "also": true}),
        json!({"do": "place", "object": 1, "transform": [[0, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0]]}),
    ] {
        assert!(serde_json::from_value::<Edit>(bad).is_err());
    }
}

#[test]
fn a_group_is_copied_and_dropped_as_one_thing() {
    let start = Project::from_model("bambu-project.3mf");
    // The lamp's shade and the hole for its cable came as one object.
    let group = |project: &Project, position: usize| project.scene.objects[position].group;
    let lamp = start.ids(&[0, 1]);
    assert!(group(&start, 0).is_some());
    assert_eq!(group(&start, 0), group(&start, 1));
    assert_eq!(group(&start, 6), None, "a single part isn't a group");

    let copy = Edit::Duplicate {
        objects: lamp.clone(),
        by: [0.0, 0.0, 5.0],
        plate: None,
    };
    let copied = change(&start, &copy).unwrap();
    assert_eq!(group(&copied, 7), group(&copied, 8));
    assert_ne!(group(&copied, 7), group(&copied, 0));

    let lift = Edit::Move {
        objects: vec![lamp[1]],
        by: [0.0, 0.0, 3.0],
    };
    let lifted = change(&start, &lift).unwrap();
    let height = |project: &Project, position: usize| project.scene.objects[position].bounds.min[2];
    let gap = height(&lifted, 1) - height(&lifted, 0);
    let drop = |together| Edit::DropToBed {
        objects: lamp.clone(),
        together,
    };
    let together = change(&lifted, &drop(true)).unwrap();
    let heights = [height(&together, 0), height(&together, 1)];
    assert!(heights[0].min(heights[1]).abs() < 1e-9);
    assert!((heights[1] - heights[0] - gap).abs() < 1e-9);
    let apart = change(&lifted, &drop(false)).unwrap();
    assert!(height(&apart, 0).abs() < 1e-9 && height(&apart, 1).abs() < 1e-9);

    // Objects that don't belong together each land by themselves.
    let mut mixed = lamp.clone();
    mixed.extend(start.ids(&[6]));
    let lift = Edit::Move {
        objects: start.ids(&[6]),
        by: [0.0, 0.0, 50.0],
    };
    let drop = Edit::DropToBed {
        objects: mixed,
        together: true,
    };
    let landed = change(&change(&lifted, &lift).unwrap(), &drop).unwrap();
    assert!(height(&landed, 6).abs() < 1e-9);
    assert!((height(&landed, 1) - height(&landed, 0) - gap).abs() < 1e-9);

    let ungrouped = change(
        &start,
        &Edit::Ungroup {
            objects: vec![lamp[0]],
        },
    )
    .unwrap();
    assert_eq!((group(&ungrouped, 0), group(&ungrouped, 1)), (None, None));
    assert!(
        change(
            &ungrouped,
            &Edit::Ungroup {
                objects: lamp.clone()
            }
        )
        .is_err()
    );
    assert!(
        change(
            &start,
            &Edit::Group {
                objects: vec![lamp[0]]
            }
        )
        .is_err()
    );
    let all = start.ids(&[0, 1, 6]);
    let grouped = change(&start, &Edit::Group { objects: all }).unwrap();
    assert_eq!(group(&grouped, 6), group(&grouped, 0));
}

/// Whatever is made of a part of unknown size has an unknown size too, until somebody sets it.
#[test]
fn an_unknown_size_stays_until_it_is_accepted() {
    let mut project = Project::from_model("cube-binary.stl");
    project.scene.objects[0].size_unknown = true;
    let id = project.ids(&[0])[0];
    let unknown = |project: &Project| -> Vec<bool> {
        let objects = project.scene.objects.iter();
        objects.map(|object| object.size_unknown).collect()
    };
    let copy = Edit::Duplicate {
        objects: vec![id],
        by: [2.0, 0.0, 0.0],
        plate: None,
    };
    let project = project.change(&copy).unwrap().0;
    assert_eq!(unknown(&project), [true, true]);
    let cut = Edit::Cut {
        object: id,
        point: [0.5, 0.5, 0.5],
        direction: [0.0, 0.0, 1.0],
        keep: studio_edit::Side::Both,
    };
    let project = project.change(&cut).unwrap().0;
    assert_eq!(unknown(&project), [true, true, true]);
    let accept = Edit::AcceptSize { objects: vec![id] };
    let project = project.change(&accept).unwrap().0;
    assert_eq!(unknown(&project), [false, true, true]);
    // Joining one that's known with one that isn't.
    let join = Edit::Combine {
        how: studio_edit::How::Join,
        objects: project.ids(&[0, 1]),
        keep_tools: false,
    };
    assert_eq!(unknown(&project.change(&join).unwrap().0), [true, true]);
}
