mod common;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::describe;
use serde_json::{Map, Value, json};
use std::fs;
use studio_mesh::{Colour, MeshError, Model, Object, Status};
use studio_reference::{Answer, Case, cases, differences};

fn read(case: &Case) -> Result<Model, MeshError> {
    let bytes = fs::read(&case.path).unwrap();
    if case.name.ends_with(".glb") {
        Model::from_glb(&bytes)
    } else {
        Model::from_gltf(&bytes)
    }
}

fn hex(colour: &Colour) -> String {
    colour
        .iter()
        .fold("#".to_owned(), |text, part| format!("{text}{part:02X}"))
}

fn describe_object(object: &Object) -> Value {
    let mut found = describe(
        &object.mesh,
        &object.mesh.placed_bounds(&object.transform).unwrap(),
    );
    let rows = object.transform.rows().iter().flatten().copied();
    found["matrix"] = rows.chain([0.0, 0.0, 0.0, 1.0]).collect();
    found["name"] = object.name.clone().into();
    found["kind"] = "mesh".into();
    found["sourceNode"] = object.source[0].into();
    found["sourcePrimitive"] = object.source[1].into();
    if let Some(colour) = &object.colour {
        found["displayColor"] = hex(colour).into();
    }
    if let Some(faces) = &object.corner_colours {
        let painted: Map<_, _> = faces
            .iter()
            .enumerate()
            .map(|(i, corners)| (format!("f:{i}"), corners.iter().map(hex).collect()))
            .collect();
        found["annotations"] = json!({ "displayColors": painted });
    }
    found["storedFiles"] = if object.texture.is_some() {
        json!(["mesh", "preview", "texture"])
    } else {
        json!(["mesh", "preview"])
    };
    found
}

/// What Python recorded, without the parts that aren't the importer's: IDs, checks it doesn't
/// run, and its wording of the findings.
fn compare(scene: &Value, model: &Model) -> Vec<String> {
    let mut expected = scene["objects"].clone();
    for object in expected.as_array_mut().unwrap() {
        object.as_object_mut().unwrap().remove("objectId");
        object["geometryReport"]
            .as_object_mut()
            .unwrap()
            .retain(|_, value| value != "notTested");
    }
    let actual: Value = model.objects.iter().map(describe_object).collect();
    let mut found = differences(&expected, &actual, 1e-9);
    let wanted: Vec<_> = scene["preservation"]["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| {
            (
                finding["feature"].as_str().unwrap(),
                finding["status"].as_str().unwrap(),
            )
        })
        .collect();
    let status = |status| match status {
        Status::Transformed => "transformed",
        Status::Unsupported => "unsupported",
    };
    let findings: Vec<_> = model
        .findings
        .iter()
        .map(|f| (f.feature, status(f.status)))
        .collect();
    if findings != wanted {
        found.push(format!("findings: expected {wanted:?}, got {findings:?}"));
    }
    found
}

#[test]
fn every_recorded_gltf_matches_python() {
    let (mut matched, mut refused) = (0, 0);
    for case in cases().unwrap() {
        if !case.name.ends_with(".glb") && !case.name.ends_with(".gltf") {
            continue;
        }
        match (&case.answer, read(&case)) {
            (Answer::Refused(reason), result) => {
                assert!(
                    matches!(result, Err(MeshError::Gltf(_))),
                    "{}: Python refused it: {reason}",
                    case.name
                );
                refused += 1;
            }
            (Answer::Scene(scene), Ok(model)) => {
                assert_eq!(compare(scene, &model), [""; 0], "{}", case.name);
                matched += 1;
            }
            (_, Err(error)) => panic!("{}: {error}", case.name),
        }
    }
    assert_eq!((matched, refused), (3, 4));
}

/// The recorded answers don't include pixels, so these are the values the model was made with.
#[test]
fn textures_keep_their_pixels_and_places() {
    let case = cases()
        .unwrap()
        .into_iter()
        .find(|case| case.name == "assembly.glb")
        .unwrap();
    let model = read(&case).unwrap();
    let textured: Vec<_> = model
        .objects
        .iter()
        .filter_map(|object| object.texture.as_ref())
        .collect();
    let [texture] = textured[..] else {
        panic!("one object has a texture");
    };
    assert_eq!((texture.image.width, texture.image.height), (2, 2));
    assert_eq!(
        texture.image.rgb,
        [255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30]
    );
    assert_eq!(
        (
            texture.sampler.magnify,
            texture.sampler.wrap_s,
            texture.sampler.wrap_t
        ),
        (Some(9728), Some(33071), None)
    );
    assert_eq!(texture.corners.len(), 6);
    let [u, v] = texture.corners[1][2];
    assert!((u - 15000.0 / 65535.0).abs() < 1e-7 && (v - 50535.0 / 65535.0).abs() < 1e-7);
}

/// The same model as text, with its data and one image written into it.
#[test]
fn text_files_with_images_inside_give_the_same_model() {
    let case = cases()
        .unwrap()
        .into_iter()
        .find(|case| case.name == "assembly.glb")
        .unwrap();
    let bytes = fs::read(&case.path).unwrap();
    let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let mut doc: Value = serde_json::from_slice(&bytes[20..20 + length]).unwrap();
    let data = &bytes[28 + length..];
    let uri = |kind: &str, data: &[u8]| {
        Value::from(format!("data:{kind};base64,{}", STANDARD.encode(data)))
    };

    let view = &doc["bufferViews"][doc["images"][0]["bufferView"].as_u64().unwrap() as usize];
    let start = view["byteOffset"].as_u64().unwrap() as usize;
    let png = &data[start..start + view["byteLength"].as_u64().unwrap() as usize];
    doc["images"][0] = json!({ "uri": uri("image/png", png) });
    let size = doc["buffers"][0]["byteLength"].as_u64().unwrap() as usize;
    doc["buffers"][0]["uri"] = uri("application/octet-stream", &data[..size]);
    assert_eq!(Model::from_gltf(doc.to_string().as_bytes()), read(&case));

    let mut wrong_kind = doc.clone();
    wrong_kind["images"][0]["mimeType"] = json!("image/jpeg");
    let mut elsewhere = doc.clone();
    elsewhere["images"][0]["uri"] = json!("texture.png");
    let mut damaged = doc.clone();
    damaged["images"][0]["uri"] = uri("image/png", &png[..png.len() / 2]);
    for doc in [wrong_kind, elsewhere, damaged] {
        assert!(Model::from_gltf(doc.to_string().as_bytes()).is_err());
    }
}

/// A cube as one-file glTF, changed by `edit` before it's written.
fn edited(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let case = cases()
        .unwrap()
        .into_iter()
        .find(|case| case.name == "cube-embedded.gltf")
        .unwrap();
    let mut doc = serde_json::from_slice(&fs::read(case.path).unwrap()).unwrap();
    edit(&mut doc);
    doc.to_string().into_bytes()
}

fn refusal(edit: impl FnOnce(&mut Value)) -> Option<MeshError> {
    Model::from_gltf(&edited(edit)).err()
}

#[test]
fn files_that_need_something_unsupported_are_refused() {
    assert_eq!(refusal(|_| ()), None);
    type Edit = fn(&mut Value);
    let edits: [(&str, Edit); 17] = [
        ("a link anywhere", |doc| {
            doc["extras"] = json!({"deep": [{"URI": "http://x"}]})
        }),
        ("a required extension", |doc| {
            doc["extensionsRequired"] = json!(["KHR_draco_mesh_compression"])
        }),
        ("a skeleton", |doc| doc["skins"] = json!([{}])),
        ("version 1", |doc| doc["asset"]["version"] = json!("1.0")),
        ("points", |doc| {
            doc["meshes"][0]["primitives"][0]["mode"] = json!(0)
        }),
        ("sparse data", |doc| {
            doc["accessors"][0]["sparse"] = json!({})
        }),
        ("a table past the end", |doc| {
            doc["accessors"][0]["count"] = json!(9)
        }),
        ("a huge table", |doc| {
            doc["accessors"][1]["count"] = json!(u64::MAX)
        }),
        ("a misaligned table", |doc| {
            doc["accessors"][1]["byteOffset"] = json!(1)
        }),
        ("a missing mesh", |doc| doc["nodes"][0]["mesh"] = json!(1)),
        ("a negative index", |doc| {
            doc["nodes"][0]["mesh"] = json!(-1)
        }),
        ("a part inside itself", |doc| {
            doc["nodes"][0]["children"] = json!([0])
        }),
        ("a flattened part", |doc| {
            doc["nodes"][0]["scale"] = json!([1, 0, 1])
        }),
        ("a part far away", |doc| {
            doc["nodes"][0]["translation"] = json!([1001, 0, 0])
        }),
        ("a malformed rotation", |doc| {
            doc["nodes"][0]["rotation"] = json!([0, 0, 0, 2])
        }),
        ("an empty scene", |doc| {
            doc["scenes"][0]["nodes"] = json!([])
        }),
        ("the wrong data size", |doc| {
            doc["buffers"][0]["byteLength"] = json!(100)
        }),
    ];
    for (name, edit) in edits {
        assert!(refusal(edit).is_some(), "{name} should be refused");
    }
}

#[test]
fn hostile_nesting_and_sharing_stay_within_limits() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(Model::from_gltf(deep.as_bytes()).is_err());
    assert!(
        refusal(|doc| doc["extras"] = (0..60).fold(json!(1), |inner, _| json!([inner]))).is_some()
    );

    let chain = |length: usize| {
        move |doc: &mut Value| {
            let nodes = (0..length).map(|i| {
                if i + 1 < length {
                    json!({"children": [i + 1]})
                } else {
                    json!({"mesh": 0})
                }
            });
            doc["nodes"] = nodes.collect();
        }
    };
    assert_eq!(refusal(chain(32)), None);
    assert!(refusal(chain(33)).is_some());

    // A small file can place one mesh many times.
    let copies = |count: usize| {
        move |doc: &mut Value| {
            doc["nodes"] = (0..count).map(|_| json!({"mesh": 0})).collect();
            doc["scenes"][0]["nodes"] = (0..count).collect();
        }
    };
    assert_eq!(refusal(copies(128)), None);
    assert!(refusal(copies(129)).is_some());
}

/// One table of corners, shared by as many parts as the format allows. Going through the whole
/// table for each part would take hours.
#[test]
fn sharing_a_large_table_does_not_multiply_the_work() {
    let corners = 750_000;
    let mut data = vec![0; corners * 12];
    for (row, axis) in [(1, 0), (2, 1)] {
        data[row * 12 + axis * 4..][..4].copy_from_slice(&0.01_f32.to_le_bytes());
    }
    let indices = data.len();
    data.extend([0, 1, 2, 0]);
    let file = |tables: usize, meshes: usize, parts: usize| {
        let part = |i: usize| json!({"attributes": {"POSITION": i % tables + 1}, "indices": 0});
        let mut accessors =
            vec![json!({"bufferView": 1, "componentType": 5121, "count": 3, "type": "SCALAR"})];
        let table =
            json!({"bufferView": 0, "componentType": 5126, "count": corners, "type": "VEC3"});
        accessors.resize(tables + 1, table);
        let doc = json!({
            "asset": {"version": "2.0"},
            "nodes": [{"mesh": 0}],
            "meshes": (0..meshes).map(|_| json!({"primitives": (0..parts).map(part).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "accessors": accessors,
            "bufferViews": [
                {"buffer": 0, "byteLength": indices},
                {"buffer": 0, "byteOffset": indices, "byteLength": 4},
            ],
            "buffers": [{
                "byteLength": data.len(),
                "uri": format!("data:application/octet-stream;base64,{}", STANDARD.encode(&data)),
            }],
        });
        Model::from_gltf(doc.to_string().as_bytes())
    };
    let shared = file(1, 128, 128).unwrap();
    assert_eq!(shared.objects.len(), 128);
    assert_eq!(shared.objects[127].mesh.vertices().len(), 3);
    // The same data described again and again, to get around checking it once.
    assert!(file(128, 1, 128).is_err());
}

/// Positions may be negative, but colours may not, even when both come from the same table.
#[test]
fn a_table_used_twice_is_checked_for_both_uses() {
    let with_corner = |value: f32| {
        Model::from_gltf(&edited(|doc| {
            let uri = doc["buffers"][0]["uri"].as_str().unwrap().to_owned();
            let (kind, text) = uri.split_once(',').unwrap();
            let mut data = STANDARD.decode(text).unwrap();
            data[..4].copy_from_slice(&value.to_le_bytes());
            doc["buffers"][0]["uri"] = format!("{kind},{}", STANDARD.encode(data)).into();
            let part = doc["meshes"][0]["primitives"][0].clone();
            let mut coloured = part.clone();
            coloured["attributes"]["COLOR_0"] = json!(0);
            // The first part has already checked the table as positions.
            doc["meshes"][0]["primitives"] = json!([part, coloured]);
        }))
    };
    assert!(
        with_corner(0.001).unwrap().objects[1]
            .corner_colours
            .is_some()
    );
    assert!(with_corner(-0.001).is_err());
}

#[test]
fn a_description_over_the_limit_is_refused_as_in_python() {
    // One or three bytes each here, but six characters in the form that's measured.
    for letter in ["\u{7f}", "\u{4e00}"] {
        let text = |count: usize| letter.repeat(count);
        assert_eq!(refusal(|doc| doc["extras"] = text(690_000).into()), None);
        assert!(refusal(|doc| doc["extras"] = text(700_000).into()).is_some());
    }
}

#[test]
fn loops_between_parts_are_refused() {
    let looped = |doc: &mut Value| {
        doc["nodes"] = json!([{"mesh": 0}, {"children": [2]}, {"children": [1]}]);
    };
    assert!(refusal(looped).is_some());
}

#[test]
fn names_lose_only_what_cannot_be_seen() {
    let name = |text: &str| {
        let bytes = edited(|doc| doc["nodes"][0]["name"] = text.into());
        Model::from_gltf(&bytes).unwrap().objects[0].name.clone()
    };
    assert_eq!(
        name(" Bracket \"A\" \\ caf\u{e9} e\u{301} \u{76d2}\u{1f9e9} "),
        "Bracket \"A\" \\ caf\u{e9} e\u{301} \u{76d2}\u{1f9e9}"
    );
    assert_eq!(name("a\u{200b}b\u{202e}c\n\u{0}d"), "abcd");
    assert_eq!(name("\u{200b} "), "Node 1");
    assert_eq!(name(&"x".repeat(500)).len(), 160);
}
