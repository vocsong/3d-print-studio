//! Turns results into the form that Python's answers are in.

// Each test file is built on its own and doesn't use everything here.
#![allow(dead_code)]

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use studio_mesh::{Assembly, Bounds, Colour, Mesh, Model, Object, Role, Source, Status, Transform};
use studio_reference::differences;

/// The parts of a recorded object that come from its mesh.
pub fn describe(mesh: &Mesh, bounds: &Bounds) -> Value {
    let report = mesh.report();
    let bytes: Vec<u8> = mesh
        .corners()
        .flatten()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    let sha256 = sha256(&bytes);
    json!({
        "trianglesSha256": sha256,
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
    })
}
pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut text, byte| {
            write!(text, "{byte:02x}").unwrap();
            text
        })
}

fn hex(colour: &[u8]) -> String {
    colour
        .iter()
        .fold("#".to_owned(), |text, part| format!("{text}{part:02X}"))
}

pub fn matrix(transform: &Transform) -> Value {
    transform
        .rows()
        .iter()
        .flatten()
        .copied()
        .chain([0.0, 0.0, 0.0, 1.0])
        .collect()
}

fn by_face<T>(faces: impl IntoIterator<Item = (u32, T)>) -> Value
where
    T: Into<Value>,
{
    let faces = faces
        .into_iter()
        .map(|(face, value)| (format!("f:{face}"), value.into()));
    faces.collect::<Map<_, _>>().into()
}

/// `ids` are the names Python gives the filaments.
fn describe_object(object: &Object, ids: &[String]) -> Value {
    let mut found = describe(
        &object.mesh,
        &object.mesh.placed_bounds(&object.transform).unwrap(),
    );
    found["matrix"] = matrix(&object.transform);
    found["name"] = object.name.clone().into();
    found["kind"] = "mesh".into();
    if let Some(filament) = object.filament {
        found["filamentId"] = ids[filament].clone().into();
    }
    if let Some(colour) = &object.colour {
        found["displayColor"] = hex(colour).into();
    }
    if let Some(role) = &object.vendor_role {
        found["vendorPartRole"] = role.clone().into();
    }
    let mut annotations = Map::new();
    if let Some(faces) = &object.corner_colours {
        let colours =
            |corners: &[Colour; 3]| corners.iter().map(|colour| hex(colour)).collect::<Value>();
        annotations.insert(
            "displayColors".into(),
            by_face(faces.iter().map(|(face, c)| (*face, colours(c)))),
        );
    }
    if !object.face_filaments.is_empty() {
        let faces = object
            .face_filaments
            .iter()
            .map(|(face, filament)| (*face, ids[*filament].clone()));
        annotations.insert("faceFilaments".into(), by_face(faces));
    }
    if !object.vendor_paint.is_empty() {
        annotations.insert(
            "vendor".into(),
            by_face(
                object
                    .vendor_paint
                    .iter()
                    .map(|(face, paint)| (*face, json!(paint))),
            ),
        );
    }
    if !annotations.is_empty() {
        found["annotations"] = annotations.into();
    }
    let texture = object.texture.is_some();
    found["storedFiles"] = if texture {
        json!(["mesh", "preview", "texture"])
    } else {
        json!(["mesh", "preview"])
    };
    match &object.source {
        Source::Gltf { node, part } => {
            found["sourceNode"] = (*node).into();
            found["sourcePrimitive"] = (*part).into();
        }
        Source::ThreeMf(assembly) => {
            found["assembly"] = describe_assembly(assembly);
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

fn describe_assembly(assembly: &Assembly) -> Value {
    let step = |step: &studio_mesh::Step| json!({"index": step.index, "name": step.name, "matrix": matrix(&step.transform)});
    json!({
        "buildKey": format!("build-{}", assembly.build + 1),
        "rootMatrix": matrix(&assembly.root_transform),
        "rootName": assembly.root_name,
        "sourceObjectId": assembly.root_id.to_string(),
        "path": assembly.path.iter().map(step).collect::<Vec<_>>(),
    })
}

/// Lists the differences from what Python recorded. Leaves out what isn't the importer's: IDs
/// made from a file's bytes, checks Python doesn't run, and its wording of the findings.
pub fn compare(scene: &Value, model: &Model, file: &[u8]) -> Vec<String> {
    let mut expected = json!({
        "objects": scene["objects"],
        "plates": scene["plates"],
        "filaments": scene["filaments"],
        "settings": scene.get("importedSettings").cloned().unwrap_or_else(|| json!({})),
        "unit": scene["preservation"]["sourceUnits"],
        "unread": scene["preservation"].get("originalOnlyParts").cloned().unwrap_or_else(|| json!([])),
    });
    let features = scene["preservation"]["features"].as_array().unwrap().iter();
    expected["findings"] = features
        .map(|finding| json!([finding["feature"], finding["status"]]))
        .collect();
    let mut positions = Map::new();
    for (position, object) in expected["objects"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        let object = object.as_object_mut().unwrap();
        positions.insert(
            object
                .remove("objectId")
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned(),
            position.into(),
        );
        object.remove("partId");
        object["geometryReport"]
            .as_object_mut()
            .unwrap()
            .retain(|_, value| value != "notTested");
        if let Some(assembly) = object.get_mut("assembly") {
            let key = assembly["buildKey"]
                .as_str()
                .unwrap()
                .split_once('-')
                .unwrap()
                .1
                .to_owned();
            assembly["buildKey"] = key.into();
        }
    }
    for plate in expected["plates"].as_array_mut().unwrap() {
        let ids = plate["objectIds"].as_array().unwrap();
        plate["objectIds"] = ids
            .iter()
            .map(|id| positions[id.as_str().unwrap()].clone())
            .collect();
    }

    let prefix = &sha256(file)[..16];
    let ids: Vec<_> = (1..=model.filaments.len())
        .map(|number| format!("{prefix}-filament-{number}"))
        .collect();
    let filaments = model.filaments.iter().zip(&ids).map(|(filament, id)| {
        let mut found =
            json!({"id": id, "material": filament.material, "color": hex(&filament.colour[..3])});
        if filament.colour[3] != 255 {
            found["opacity"] = filament.colour[3].into();
        }
        if let Some(name) = &filament.name {
            found["name"] = name.clone().into();
        }
        found
    });
    let plates = model.plates.iter().map(|plate| {
        let mut found = json!({"id": plate.id, "objectIds": plate.objects});
        if let Some(name) = &plate.name {
            found["name"] = name.clone().into();
        }
        found
    });
    let findings = model.findings.iter().map(|finding| {
        let status = match finding.status {
            Status::Retained => "retained",
            Status::Transformed => "transformed",
            Status::Unsupported => "unsupported",
        };
        json!([finding.feature, status])
    });
    let actual = json!({
        "objects": model.objects.iter().map(|object| describe_object(object, &ids)).collect::<Vec<_>>(),
        "plates": plates.collect::<Vec<_>>(),
        "filaments": filaments.collect::<Vec<_>>(),
        "settings": model.settings,
        "unit": model.source_unit,
        "unread": model.unread_parts,
        "findings": findings.collect::<Vec<_>>(),
    });
    differences(&expected, &actual, 1e-9)
}
