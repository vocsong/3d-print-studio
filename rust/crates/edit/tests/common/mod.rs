//! Projects to change, and the form Python's answers are in.

// Each test file is built on its own and doesn't use everything here.
#![allow(dead_code)]

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    sync::Arc,
};
use studio_mesh::{Mesh, Unit};
use studio_reference::cases;
use studio_scene::{Object, Scene};
use studio_worker::Output;

/// A project and the meshes in it, by file name.
#[derive(Clone)]
pub struct Project {
    pub scene: Scene<String>,
    pub meshes: HashMap<String, Arc<Mesh>>,
}

impl Project {
    /// What importing one of the recorded models gives.
    pub fn from_model(name: &str) -> Self {
        let case = cases().unwrap().into_iter().find(|case| case.name == name);
        let folder = tempfile::tempdir().unwrap();
        fs::copy(case.unwrap().path, folder.path().join("input")).unwrap();
        let format = match name.rsplit_once('.').unwrap().1 {
            "stl" => "Stl",
            "step" => "Step",
            "3mf" => "ThreeMf",
            "glb" => "Glb",
            _ => "Gltf",
        };
        let request = json!({ "format": format, "file_name": name, "unit": "Millimetre" });
        let mut output = Output::new(folder.path().to_owned());
        let scene = studio_import::work(request, folder.path(), &mut output).unwrap();
        let scene: Scene<String> = serde_json::from_value(scene).unwrap();
        let files = scene.objects.iter().map(|object| object.mesh.clone());
        let meshes = files.map(|file| {
            let bytes = fs::read(folder.path().join(&file)).unwrap();
            let mesh = Mesh::from_stl(&bytes, Unit::Millimetre).unwrap();
            (file, Arc::new(mesh))
        });
        Self {
            meshes: meshes.collect(),
            scene,
        }
    }

    pub fn empty() -> Self {
        Self {
            scene: Scene {
                filaments: Vec::new(),
                ..Scene::blank()
            },
            meshes: HashMap::new(),
        }
    }

    pub fn mesh(&self, file: &String) -> Option<Arc<Mesh>> {
        self.meshes.get(file).cloned()
    }

    pub fn ids(&self, positions: &[usize]) -> Vec<u32> {
        let objects = &self.scene.objects;
        positions
            .iter()
            .map(|&position| objects[position].id)
            .collect()
    }

    /// Everything a recorded step says about the project.
    pub fn describe(&self) -> Value {
        let scene = &self.scene;
        let filament = |id: u32| {
            let mut filaments = scene.filaments.iter();
            filaments.position(|filament| filament.id == id).unwrap()
        };
        let position = |id: &u32| {
            let mut objects = scene.objects.iter();
            objects.position(|object| object.id == *id).unwrap()
        };
        let plates = scene.plates.iter().map(|plate| {
            let objects: Vec<_> = plate.objects.iter().map(position).collect();
            json!({ "id": plate.id, "objects": objects })
        });
        let filaments = scene.filaments.iter().map(|filament| {
            let mut found = json!({
                "material": filament.material,
                "color": hex(&filament.colour[..3]),
            });
            if let Some(name) = &filament.name {
                found["name"] = name.clone().into();
            }
            found
        });
        json!({
            "objects": scene.objects.iter().map(|object| self.describe_object(object, &filament)).collect::<Vec<_>>(),
            "plates": plates.collect::<Vec<_>>(),
            "filaments": filaments.collect::<Vec<_>>(),
        })
    }

    fn describe_object(&self, object: &Object<String>, filament: &dyn Fn(u32) -> usize) -> Value {
        let mesh = &self.meshes[&object.mesh];
        assert_eq!(mesh.report(), object.report);
        let corners = mesh.corners().flatten().flatten();
        let bytes: Vec<u8> = corners.flat_map(f32::to_le_bytes).collect();
        let report = object.report;
        let rows = object.transform.rows().iter().flatten().copied();
        let mut found = json!({
            "name": object.name,
            "kind": if object.solid.is_some() { "imported_solid" } else { "mesh" },
            "matrix": rows.chain([0.0, 0.0, 0.0, 1.0]).collect::<Vec<_>>(),
            "bounds": [object.bounds.min, object.bounds.max],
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
            "trianglesSha256": hex_lower(&Sha256::digest(&bytes)),
            "texture": object.texture.is_some(),
        });
        if let Some(id) = object.filament {
            found["filament"] = filament(id).into();
        }
        if let Some(colour) = &object.colour {
            found["displayColor"] = hex(colour).into();
        }
        let mut paint = Map::new();
        if !object.face_filaments.is_empty() {
            let layer = by_face(&object.face_filaments, |id| filament(*id).into());
            paint.insert("faceFilaments".into(), layer);
        }
        if !object.corner_colours.is_empty() {
            let layer = by_face(&object.corner_colours, |corners| {
                corners.iter().map(|colour| hex(colour)).collect()
            });
            paint.insert("displayColors".into(), layer);
        }
        if !object.vendor_paint.is_empty() {
            let layer = by_face(&object.vendor_paint, |paint| json!(paint));
            paint.insert("vendor".into(), layer);
        }
        if !paint.is_empty() {
            found["paint"] = paint.into();
        }
        found
    }
}

/// Python's answer, without the checks it says it didn't run.
pub fn tidy(mut scene: Value) -> Value {
    for object in scene["objects"].as_array_mut().unwrap() {
        let report = object["geometryReport"].as_object_mut().unwrap();
        report.retain(|_, value| value != "notTested");
    }
    scene
}

pub fn numbers<const N: usize>(value: &Value) -> [f64; N] {
    std::array::from_fn(|position| value[position].as_f64().unwrap())
}

fn hex(colour: &[u8]) -> String {
    let parts = colour.iter().map(|part| format!("{part:02X}"));
    format!("#{}", parts.collect::<String>())
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn by_face<T>(faces: &BTreeMap<u32, T>, value: impl Fn(&T) -> Value) -> Value {
    let faces = faces.iter();
    let faces = faces.map(|(face, painted)| (format!("f:{face}"), value(painted)));
    faces.collect::<Map<_, _>>().into()
}
