use serde_json::{Value, json};
use studio_mesh::{MAX_TRIANGLES, Mesh};
use studio_scene::{FileKind, Scene};

/// Two objects on two plates, the second one made from dimensions. Numbers that need every digit
/// catch careless saving.
fn sample() -> Value {
    let corners = [[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 1.0 / 3.0, 0.0]];
    let mesh = Mesh::new(&corners, &[[0, 1, 2]]).unwrap();
    let object = |id: u32| {
        json!({
            "id": id, "name": "Part", "mesh": 7, "solid": 8,
            "transform": [[0.1, 0.0, 0.0, 1e-17], [0.0, 1.0 / 3.0, 0.0, 2.2], [0.0, 0.0, 1.0, 5.0]],
            "report": mesh.report(), "bounds": mesh.bounds(),
            "role": "Model", "printable": true, "filament": 1, "colour": [1, 2, 3, 255],
            "face_filaments": {"0": 2}, "corner_colours": {"0": [[0, 0, 0, 0], [1, 1, 1, 1], [2, 2, 2, 2]]},
            "vendor_paint": {"0": {"paint_color": "4"}}, "vendor_role": null,
            "texture": {"image": 9, "corners": 10, "sampler": {"magnify": 9729, "minify": null, "wrap_s": null, "wrap_t": null}},
            "group": 4, "import": 0, "source": {"Gltf": {"node": 1, "part": 0}},
        })
    };
    let mut made_here = object(5);
    made_here["lost_paint"] =
        json!({"filaments": 1, "supports": 3, "seams": 0, "colours": 0, "vendor": 2});
    made_here["support_paint"] = json!({"0": "enforce"});
    made_here["seam_paint"] = json!({"0": "block"});
    made_here["recipe"] = json!({
        "base": {"shape": "block", "width": 20.1, "depth": 12.0, "height": 1.0 / 3.0},
        "edges": {"kind": "round", "size": 2.5},
        "holes": [{
            "start": [1.0, 2.0, 3.0], "direction": [0.0, 0.0, -1.0], "diameter": 4.2,
            "depth": 5.0, "count": 3, "step": [6.0, 0.0, 0.0],
        }],
    });
    json!({
        "format": 1,
        "objects": [object(1), made_here],
        "plates": [{"id": "1", "name": "First", "objects": [5]}, {"id": "b", "name": null, "objects": [1]}],
        "filaments": [
            {"id": 1, "material": "PLA", "name": null, "colour": [0, 0, 0, 255]},
            {"id": 2, "material": "PETG", "name": "Blue", "colour": [0, 0, 255, 255]},
        ],
        "imports": [{
            "file": 11, "file_name": "part.glb", "unit": "metre", "settings": {"layer_height": 0.2},
            "findings": [{"feature": "units", "status": "Transformed", "detail": "Converted."}],
            "unread_parts": [],
        }],
    })
}

fn load(value: &Value) -> Result<Scene<i64>, String> {
    let scene: Scene<i64> =
        serde_json::from_str(&value.to_string()).map_err(|error| error.to_string())?;
    scene.check().map_err(|error| error.to_string())?;
    Ok(scene)
}

#[test]
fn saving_and_loading_changes_nothing() {
    let scene = load(&sample()).unwrap();
    let saved = serde_json::to_string(&scene).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap(), sample());
    assert_eq!(load(&serde_json::from_str(&saved).unwrap()).unwrap(), scene);
}

#[test]
fn a_blank_scene_is_sound() {
    Scene::<i64>::blank().check().unwrap();
}

#[test]
fn every_file_is_renamed() {
    let scene = load(&sample()).unwrap();
    let mut seen = Vec::new();
    let renamed = scene.map_files(|kind, file| {
        seen.push((kind, file));
        Ok::<_, ()>(file + 100)
    });
    let object = [
        (FileKind::Mesh, 7),
        (FileKind::Solid, 8),
        (FileKind::Picture, 9),
        (FileKind::PicturePlaces, 10),
    ];
    let original = [(FileKind::Original, 11)];
    assert_eq!(seen, [&object[..], &object, &original].concat());
    let renamed = renamed.unwrap();
    assert_eq!(renamed.imports[0].file, Some(111));
    let object = &renamed.objects[1];
    let texture = object.texture.as_ref().unwrap();
    let files = (object.mesh, object.solid, texture.image, texture.corners);
    assert_eq!(files, (107, Some(108), 109, 110));
    let failed = load(&sample())
        .unwrap()
        .map_files(|_, _| Err::<(), _>("no"));
    assert_eq!(failed.unwrap_err(), "no");
}

#[test]
fn scenes_that_contradict_themselves_are_refused() {
    for (place, value) in [
        ("/format", json!(2)),
        ("/plates", json!([])),
        ("/plates/0/objects", json!([])),
        ("/plates/0/objects", json!([5, 1])),
        ("/plates/0/objects", json!([5, 5])),
        ("/plates/0/objects", json!([5, 6])),
        ("/plates/1/id", json!("1")),
        ("/objects/0/id", json!(5)),
        ("/filaments/1/id", json!(1)),
        ("/objects/0/filament", json!(3)),
        ("/objects/0/face_filaments", json!({"0": 3})),
        ("/objects/0/face_filaments", json!({"1": 1})),
        ("/objects/0/vendor_paint", json!({"9": {}})),
        ("/objects/0/import", json!(1)),
        // Flat, so nothing could be drawn or printed.
        ("/objects/0/transform/0", json!([0.0, 0.0, 0.0, 0.0])),
        ("/objects/0/role", json!("Unknown")),
        ("/objects/0/bounds/min/0", json!(9.0)),
        ("/objects/0/bounds/max/2", json!(1_000_001.0)),
        ("/objects/0/report/triangles", json!(0)),
        ("/objects/0/report/triangles", json!(MAX_TRIANGLES + 1)),
        ("/objects/0/report/degenerate", json!(1)),
        ("/objects/0/report/components", json!(2)),
        ("/objects/0/report/watertight", json!(true)),
        ("/objects/0/report/volume", json!(5.0)),
        // It's still marked as printable.
        ("/objects/0/vendor_role", json!("negative_part")),
        (
            "/filaments/0",
            json!({"id": 1, "material": "PLA", "name": null, "colour": [0, 0, 0, 255], "new": 1}),
        ),
    ] {
        let mut scene = sample();
        *scene.pointer_mut(place).unwrap() = value.clone();
        assert!(load(&scene).is_err(), "{place} = {value}");
    }
}
