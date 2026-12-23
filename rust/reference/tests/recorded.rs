use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs};
use studio_reference::{Answer, Case, cases, differences, edits, repository};

fn case(name: &str) -> Case {
    let found = cases().unwrap().into_iter().find(|case| case.name == name);
    found.unwrap_or_else(|| panic!("{name} isn't recorded"))
}

fn scene(name: &str) -> Value {
    match case(name).answer {
        Answer::Scene(scene) => scene,
        Answer::Refused(reason) => panic!("{name} was refused: {reason}"),
    }
}

/// If this fails, run `record.py` again.
#[test]
fn every_test_model_has_an_up_to_date_answer() {
    let cases = cases().unwrap();
    for case in &cases {
        let bytes = fs::read(&case.path).unwrap();
        let sha256: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            sha256, case.sha256,
            "{} changed since it was recorded",
            case.name
        );
    }
    let recorded: BTreeSet<_> = cases.into_iter().map(|case| case.name).collect();
    let mut models = BTreeSet::new();
    for folder in ["tests/fixtures", "rust/reference/inputs"] {
        for entry in fs::read_dir(repository().join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let kind = path.extension().unwrap_or_default().to_str().unwrap();
            if ["stl", "step", "stp", "3mf", "glb", "gltf"].contains(&kind) {
                models.insert(path.file_name().unwrap().to_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(recorded, models);
}

#[test]
fn files_named_refused_are_the_only_refused_ones() {
    for case in cases().unwrap() {
        let refused = matches!(case.answer, Answer::Refused(_));
        assert_eq!(refused, case.name.starts_with("refused-"), "{}", case.name);
    }
}

#[test]
fn recorded_edits_start_from_recorded_models_and_name_the_refused_ones() {
    let edits = edits().unwrap();
    assert_eq!(edits.len(), 28);
    for edit in edits {
        let objects = scene(&edit.model)["objects"].as_array().unwrap().len();
        assert!(edit.objects.iter().all(|object| *object < objects));
        let refused = edit.answer["refused"].is_string();
        assert_eq!(refused, edit.name.starts_with("refused-"), "{}", edit.name);
    }
}

/// Worked out by hand, so a mistake in the recorder can't hide behind its own output.
#[test]
fn recorded_answers_agree_with_known_sizes() {
    let sizes: [(&str, [f64; 3], f64); 4] = [
        ("cube-binary.stl", [1.0; 3], 1.0),
        ("cube-inches.stl", [25.4; 3], 25.4 * 25.4 * 25.4),
        ("cube.glb", [20.0; 3], 8000.0),
        ("cube-embedded.gltf", [20.0; 3], 8000.0),
    ];
    for (name, size, volume) in sizes {
        let object = &scene(name)["objects"][0];
        // Stored coordinates are 32-bit, so allow for their rounding.
        assert_eq!(
            differences(&json!(size), &object["dimensions"], 1e-6),
            [""; 0],
            "{name}"
        );
        let found = &object["geometryReport"]["volumeMm3"];
        assert_eq!(differences(&json!(volume), found, 1e-6), [""; 0], "{name}");
    }
    assert_eq!(
        scene("cube-open.stl")["objects"][0]["geometryReport"]["boundaryEdges"],
        3
    );
    // Both glTF forms hold the same cube.
    assert_eq!(
        scene("cube.glb")["objects"][0]["trianglesSha256"],
        scene("cube-embedded.gltf")["objects"][0]["trianglesSha256"]
    );
}

#[test]
fn a_scene_matches_itself_and_tiny_rounding_but_nothing_else() {
    let expected = scene("solid-bounds-cylinder.step");
    assert_eq!(differences(&expected, &expected, 0.0), [""; 0]);

    let changed = |path: &str, value: Value| {
        let mut actual = expected.clone();
        *actual.pointer_mut(path).unwrap() = value;
        differences(&expected, &actual, 1e-6)
    };
    let volume = expected["objects"][0]["geometryReport"]["volumeMm3"]
        .as_f64()
        .unwrap();
    let report = "/objects/0/geometryReport";
    assert_eq!(
        changed(&format!("{report}/volumeMm3"), json!(volume + 0.04)),
        [""; 0]
    );
    assert_eq!(
        changed(&format!("{report}/volumeMm3"), json!(volume + 0.05)).len(),
        1
    );
    assert_eq!(
        changed(&format!("{report}/triangles"), json!(331)),
        [".objects[0].geometryReport.triangles: expected 332, got 331"]
    );
    assert_eq!(
        changed(&format!("{report}/watertight"), json!(false)).len(),
        1
    );
    assert_eq!(
        changed(&format!("{report}/volumeMm3"), Value::Null).len(),
        1
    );
    assert_eq!(changed("/objects/0/name", json!("solid 1")).len(), 1);
    assert_eq!(changed("/objects", json!([])).len(), 1);
}

#[test]
fn missing_and_extra_parts_are_reported() {
    let expected = json!({"a": 1, "b": [1.0, 2.0]});
    assert_eq!(
        differences(&expected, &json!({"b": [1.0, 2.0, 3.0], "c": 2}), 1e-6),
        [
            ".a: missing, expected 1",
            ".b: expected 2 items, got 3",
            ".c: unexpected 2"
        ]
    );
}

/// Even written with a decimal point, a count that's off by a little is wrong.
#[test]
fn counts_must_match_exactly() {
    let compare = |want: Value, got: Value| differences(&want, &got, 1e-6).len();
    assert_eq!(compare(json!(332), json!(332.0)), 0);
    assert_eq!(compare(json!(332), json!(332.0001)), 1);
    assert_eq!(compare(json!(1_000_000), json!(1_000_001)), 1);
    assert_eq!(compare(json!(1_000_000), json!(1_000_001.0)), 1);
    assert_eq!(
        compare(
            json!(9_007_199_254_740_992_u64),
            json!(9_007_199_254_740_993_u64)
        ),
        1
    );
    // A measurement may come back without a decimal point.
    assert_eq!(compare(json!(20.0), json!(20)), 0);
    assert_eq!(compare(json!(20.0), json!(21)), 1);
}

#[test]
fn stored_shapes_are_recorded() {
    let step = &scene("solid-bounds-cylinder.step")["objects"][0];
    assert_eq!(step["storedFiles"], json!(["mesh", "preview", "solid"]));
    // Radius 20 mm, height 35 mm.
    let volume = std::f64::consts::PI * 400.0 * 35.0;
    let expected = json!({"valid": true, "solids": 1, "faces": 3, "volumeMm3": volume});
    assert_eq!(differences(&expected, &step["solid"], 1e-9), [""; 0]);
    assert_eq!(
        scene("cube.glb")["objects"][0]["storedFiles"],
        json!(["mesh", "preview"])
    );
}
