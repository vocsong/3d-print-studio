//! What a language model can suggest. The answers are made up here.

mod common;

use common::Project;
use serde_json::{Value, json};
use studio_edit::{
    Edit,
    suggest::{Suggestion, TASK, Table, question, read},
};
use studio_scene::{Base, EdgeKind, Edges, Holes, Recipe};

const BED: [f64; 3] = [256.0, 256.0, 200.0];

fn table(picked: &[u32]) -> Table<'_> {
    Table {
        picked,
        plate: "1",
        bed: BED,
        gap: 4.0,
        margin: 5.0,
    }
}

fn block(at: [f64; 3], size: f64) -> Edit {
    Edit::Create {
        recipe: Recipe {
            base: Base::Block {
                width: size,
                depth: size,
                height: size,
            },
            edges: Some(Edges {
                kind: EdgeKind::Round,
                size: 1.0,
            }),
            holes: vec![Holes {
                start: [size / 2.0, size / 2.0, -1.0],
                direction: [0.0, 0.0, 1.0],
                diameter: 4.0,
                depth: size + 2.0,
                count: 1,
                step: [0.0; 3],
            }],
        },
        name: Some("Secret plan".to_owned()),
        at,
        plate: "1".to_owned(),
    }
}

/// Two blocks from dimensions, and a filament.
fn project() -> Project {
    let mut project = Project::empty();
    let filament = Edit::AddFilament {
        material: "PLA from Ann's shop".to_owned(),
        name: Some("Ann's green".to_owned()),
        colour: [0xA4, 0xED, 0xCD, 255],
    };
    for edit in [
        block([10.0, 10.0, 0.0], 20.0),
        block([40.0, 10.0, 0.0], 10.0),
        filament,
    ] {
        project = project.change(&edit).unwrap().0;
    }
    project
}

fn suggested(project: &Project, answer: Value) -> Result<Suggestion, String> {
    let picked = project.ids(&[0, 1]);
    read(&answer, &project.scene, &table(&picked))
}

/// The project after a suggestion was applied.
fn after(project: &Project, answer: Value) -> Project {
    let suggestion = suggested(project, answer).unwrap();
    project.change(&suggestion.edit).unwrap().0
}

#[test]
fn every_example_in_the_task_is_understood() {
    let project = project();
    let mut kinds = Vec::new();
    let shape = r#"{"shape":"block","width":10,"depth":10,"height":10}"#;
    let lines = TASK.lines().filter(|line| line.starts_with('{'));
    for line in lines {
        let mut line = line
            .replace("[x,y,z]", "[1,2,3]")
            .replace("SHAPE", shape)
            .replace("EDGES", r#"{"kind":"bevel","size":0.5}"#);
        for letter in ["h", "d", "t", "m", "w", "r", "s", "i", "n", "c"] {
            for end in [",", "}"] {
                line = line.replace(&format!(":{letter}{end}"), &format!(":2{end}"));
            }
        }
        // After the example comes what it means.
        let mut values = serde_json::Deserializer::from_str(&line).into_iter::<Value>();
        let example = values
            .next()
            .unwrap()
            .unwrap_or_else(|e| panic!("{e}: {line}"));
        if let Some(shape) = example.get("shape").filter(|shape| shape.is_string()) {
            let base: Base = serde_json::from_value(example.clone()).unwrap();
            assert_eq!(serde_json::to_value(base).unwrap()["shape"], *shape);
            kinds.push(shape.clone());
            continue;
        }
        let kind = example["do"].clone();
        match suggested(&project, example) {
            Ok(suggestion) => {
                assert_eq!(suggestion.steps.len(), 1);
                assert!(suggestion.steps[0].len() > 8, "{:?}", suggestion.steps);
            }
            Err(why) => assert_eq!(
                (kind.as_str(), why.contains("a short reason")),
                (Some("nothing"), true)
            ),
        }
        kinds.push(kind);
    }
    kinds.sort_by_key(ToString::to_string);
    let all = kinds.len();
    kinds.dedup();
    assert_eq!((kinds.len(), all), (25 + Base::all().len(), all));
}

#[test]
fn names_and_shapes_stay_here() {
    let project = project();
    let picked = project.ids(&[1]);
    let asked = question(&project.scene, &table(&picked), "  make it taller ");
    let text = asked.to_string();
    for private in ["Secret", "Ann", "mesh\":", ".stl"] {
        assert!(!text.contains(private), "{private}: {text}");
    }
    assert_eq!(
        asked,
        json!({
            "asked": "make it taller",
            "bed": BED,
            "parts": [{
                "part": 1,
                "made": "from dimensions",
                "lowest": [40.0, 10.0, 0.0],
                "highest": [50.0, 20.0, 10.0],
                "shape": {"shape": "block", "width": 10.0, "depth": 10.0, "height": 10.0},
                "filament": null,
            }],
            "filaments": [{"filament": 1, "material": "PLA", "colour": "#A4EDCD"}],
        })
    );
}

#[test]
fn a_suggestion_does_what_it_says() {
    let start = project();
    let bounds = |project: &Project, at: usize| project.scene.objects[at].bounds;

    let moved = after(
        &start,
        json!({"do": "move", "parts": [2], "by": [0, 5, 0.5]}),
    );
    assert_eq!(bounds(&moved, 1).min, [40.0, 15.0, 0.5]);
    assert_eq!(bounds(&moved, 0), bounds(&start, 0));

    // A round part is placed by its corner too, however its recipe counts.
    let shape = json!({"shape": "cylinder", "diameter": 10, "height": 5});
    let made = json!({"do": "create", "shape": shape, "at": [100, 50, 0]});
    let words = suggested(&start, made.clone()).unwrap().steps;
    assert_eq!(
        words,
        ["Make a cylinder (diameter 10, height 5) at 100, 50, 0"]
    );
    let made = after(&start, made);
    let corner = bounds(&made, 2).min;
    assert!((corner[0] - 100.0).abs() < 0.05 && (corner[1] - 50.0).abs() < 0.05);

    // Edges and holes stay when only the size was asked for.
    let taller = json!({"shape": "block", "width": 20, "depth": 20, "height": 30});
    let taller = after(&start, json!({"do": "reshape", "part": 1, "shape": taller}));
    let recipe = taller.scene.objects[0].recipe.as_ref().unwrap();
    assert_eq!(recipe.base.name(), "Block");
    assert!(recipe.edges.is_some() && recipe.holes.len() == 1);
    assert_eq!(bounds(&taller, 0).max, [30.0, 30.0, 30.0]);

    let text = json!({"do": "add_text", "text": "HI", "at": [0, 60, 0], "height": 14, "depth": 1});
    let text = after(&start, text);
    let size = bounds(&text, 2);
    // Blocks overlap a little, so they hold together.
    assert!((size.max[1] - size.min[1] - 14.0).abs() < 0.1, "{size:?}");

    // Exactly from the top to the bottom is all the way through.
    let hole = |diameter: f64, depth: f64| {
        json!({"do": "drill", "part": 2, "start": [42, 12, 10], "direction": [0, 0, -2],
               "diameter": diameter, "depth": depth})
    };
    let volume = |project: &Project, at: usize| project.scene.objects[at].report.volume.unwrap();
    let less = |project: &Project, at: usize| volume(&start, at) - volume(project, at);
    let drilled = after(&start, hole(2.0, 10.0));
    // The hole has flat sides, so it's a little less than a round one.
    let gone = less(&drilled, 1);
    assert!((29.0..31.5).contains(&gone), "{gone}");
    // How many holes go all the way through: nothing thin is left at the end.
    let holes = |project: &Project, at: usize| {
        let mesh = project.files.find(&project.scene.objects[at].mesh).unwrap();
        1 - (mesh.vertices().len() as i64 - mesh.triangles().len() as i64 / 2) / 2
    };
    assert_eq!((holes(&start, 1), holes(&drilled, 1)), (1, 2));
    assert_eq!(holes(&after(&start, hole(2.0, 9.0)), 1), 1);
    let words = suggested(&start, hole(2.0, 10.0)).unwrap().steps;
    let expected = "Drill a hole in part 2 at 42, 12, 10, 2 mm wide and 10 mm deep";
    assert_eq!(words, [expected]);

    let slot = json!({"do": "cut_box", "part": 1, "corner": [10, 15, 15], "size": [20, 2, 5]});
    let slot = after(&start, slot);
    // Nothing thin is left where it ends with the part.
    assert!((less(&slot, 0) - 200.0).abs() < 0.01, "{}", less(&slot, 0));
    assert_eq!(slot.scene.objects.len(), 2);

    let text = |sink: bool| {
        json!({"do": "add_text", "text": "I", "at": [12, 12, 20], "height": 7, "depth": 1,
               "part": 1, "sink": sink})
    };
    let (raised, cut) = (after(&start, text(false)), after(&start, text(true)));
    assert!(less(&raised, 0) < -10.0 && less(&cut, 0) > 10.0);
    assert!((bounds(&raised, 0).max[2] - 21.0).abs() < 1e-3);
    assert!((bounds(&cut, 0).max[2] - 20.0).abs() < 1e-3);

    let base = json!({"do": "add_base", "part": 1, "thickness": 2, "margin": 3});
    let base = after(&start, base);
    let size = bounds(&base, 0);
    assert!(
        size.min[2].abs() < 1e-6 && (size.max[2] - 21.8).abs() < 1e-3,
        "{size:?}"
    );
    assert!((size.max[0] - size.min[0] - 26.0).abs() < 1e-3);

    let steps = json!({"do": "several", "steps": [
        {"do": "combine", "parts": [1, 2], "how": "join"},
        {"do": "print_with", "parts": [1], "filament": 1},
    ]});
    let words = suggested(&start, steps.clone()).unwrap().steps;
    assert_eq!(
        words,
        ["Join parts 1 and 2", "Print part 1 with filament 1"]
    );
    let joined = after(&start, steps);
    assert_eq!(joined.scene.objects.len(), 1);
    assert_eq!(joined.scene.objects[0].filament, Some(1));

    let colour = json!({"do": "add_filament", "material": "PETG", "colour": "#0a0B0c"});
    let colour = after(&start, colour).scene.filaments[1].colour;
    assert_eq!(colour, [10, 11, 12, 255]);
}

#[test]
fn anything_else_is_refused() {
    let project = project();
    let block = json!({"shape": "block", "width": 5, "depth": 5, "height": 5});
    let ball = json!({"shape": "sphere", "diameter": 5});
    let many: Vec<_> = (0..9).map(|_| json!({"do": "arrange"})).collect();
    for bad in [
        json!(null),
        json!([]),
        json!("move"),
        json!({}),
        json!({"do": "format_disk"}),
        json!({"do": "move", "parts": [1]}),
        json!({"do": "move", "parts": [1], "by": [1, 2]}),
        json!({"do": "move", "parts": [1], "by": [1, 2, "3"]}),
        json!({"do": "move", "parts": [1], "by": [1, 2, 3], "code": "rm"}),
        json!({"do": "move", "parts": [], "by": [1, 2, 3]}),
        json!({"do": "move", "parts": [0], "by": [1, 2, 3]}),
        json!({"do": "move", "parts": [3], "by": [1, 2, 3]}),
        json!({"do": "move", "parts": [1, 1], "by": [1, 2, 3]}),
        json!({"do": "move", "parts": [-1], "by": [1, 2, 3]}),
        json!({"do": "several", "steps": []}),
        json!({"do": "several", "steps": many}),
        json!({"do": "several", "steps": [{"do": "several", "steps": [{"do": "arrange"}]}]}),
        json!({"do": "reshape", "part": 1, "shape": ball}),
        json!({"do": "create", "shape": {"shape": "castle"}, "at": [0, 0, 0]}),
        json!({"do": "create", "shape": block, "at": [0, 0, 0], "name": "a", "path": "b"}),
        json!({"do": "add_filament", "material": "PLA", "colour": "green"}),
        json!({"do": "add_filament", "material": "PLA", "colour": "#12345é"}),
        json!({"do": "nothing", "why": ""}),
    ] {
        assert!(suggested(&project, bad.clone()).is_err(), "{bad}");
    }
    let why = suggested(
        &project,
        json!({"do": "nothing", "why": "Which\u{7} one?\n"}),
    );
    assert_eq!(
        why.unwrap_err(),
        "It has no suggestion for that: Which one?"
    );

    // What makes sense but can't be done is found when it's tried.
    let huge = json!({"do": "resize", "parts": [1], "factors": [1e9, 1, 1]});
    let huge = suggested(&project, huge).unwrap();
    assert!(project.change(&huge.edit).is_err());
}
