//! The app's side of an edit that changes shapes: trying it out, then saving it.

use crate::{EDIT, Edit, EditRequest, Edited, File, check_limits, input_name};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry},
    sync::Arc,
};
use studio_core::{AssetId, Error, ProjectId, Store};
use studio_mesh::{Mesh, Unit};
use studio_scene::{FileKind, Scene};
use studio_worker::{Worker, library_kind, nonsense};

/// How many bytes say where a picture sits on one triangle.
const PLACE_BYTES: usize = 24;

/// What an edit would make. It's only in memory until it's saved, so trying things out leaves
/// nothing behind.
pub struct Preview {
    pub scene: Scene<File>,
    /// What else the user should know.
    pub notes: Vec<String>,
    /// The new meshes, by the names the scene has for them.
    pub meshes: HashMap<String, Arc<Mesh>>,
    edit: Edit,
    files: BTreeMap<String, Vec<u8>>,
}

/// What [`Preview::save`] saved.
pub struct Saved {
    pub scene: Scene<i64>,
    /// The new meshes, by their numbers in the library.
    pub meshes: HashMap<i64, Arc<Mesh>>,
}

/// How a version remembers the edit that made it.
pub fn record(edit: &Edit) -> Value {
    json!({ "operation": "edit", "edit": edit })
}

fn failed(error: impl ToString) -> Error {
    Error::Job(error.to_string())
}

impl Preview {
    /// Does an edit in the helper process. Calls `check` often, and stops as soon as it fails.
    pub fn make(
        store: &Store,
        worker: &Worker,
        scene: Scene<i64>,
        edit: Edit,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let request = EditRequest { scene, edit };
        let mut inputs = Vec::new();
        for file in request.files() {
            check()?;
            inputs.push((input_name(file), store.read_asset(AssetId(file))?));
        }
        let inputs: Vec<_> = inputs.iter().map(|(n, b)| (n.as_str(), &b[..])).collect();
        let folder = store.work_folder()?;
        let (Edited { scene, notes }, mut made) =
            worker.run(EDIT, &request, &inputs, folder.path(), &check)?;
        check_limits(&scene).map_err(failed)?;

        let EditRequest { scene: old, edit } = request;
        let mut known = HashSet::new();
        old.map_files(|kind, file| {
            known.insert((kind, file));
            Ok::<_, Error>(file)
        })?;
        let (mut files, mut meshes) = (BTreeMap::new(), HashMap::new());
        let scene = scene.map_files(|kind, file| {
            check()?;
            match &file {
                // The helper has no business with the rest of the library.
                File::Saved(number) if !known.contains(&(kind, *number)) => return Err(nonsense()),
                File::Saved(_) => {}
                File::New(name) if library_kind(name) != Some(kind.name()) => {
                    return Err(nonsense());
                }
                File::New(name) => {
                    if let Entry::Vacant(entry) = files.entry(name.clone()) {
                        let bytes = made.read(name)?;
                        if kind == FileKind::Mesh {
                            let mesh = Mesh::from_stl(&bytes, Unit::Millimetre).map_err(failed)?;
                            meshes.insert(name.clone(), Arc::new(mesh));
                        }
                        entry.insert(bytes);
                    }
                }
            }
            Ok(file)
        })?;
        for object in &scene.objects {
            check()?;
            let mesh = match &object.mesh {
                File::New(name) => &meshes[name],
                File::Saved(_) => continue,
            };
            let places = object.texture.as_ref().map(|texture| &texture.corners);
            let fits = match places {
                Some(File::New(name)) => files[name].len() == mesh.triangles().len() * PLACE_BYTES,
                _ => true,
            };
            if !fits || !object.describes(mesh) {
                return Err(nonsense());
            }
        }
        Ok(Self {
            scene,
            notes,
            meshes,
            edit,
            files,
        })
    }

    /// The objects that have a new shape.
    pub fn changed(&self) -> impl Iterator<Item = u32> {
        let objects = self.scene.objects.iter();
        objects
            .filter(|object| matches!(object.mesh, File::New(_)))
            .map(|object| object.id)
    }

    /// Saves it as a new version, but only if `expected` is still the latest one.
    pub fn save(&self, store: &Store, project: ProjectId, expected: i64) -> Result<Saved, Error> {
        let mut staged = Vec::new();
        for (name, mut bytes) in self.files.iter().map(|(name, bytes)| (name, &bytes[..])) {
            let kind = library_kind(name).unwrap_or_default();
            staged.push((name, store.stage(&mut bytes, name, kind)?));
        }
        store.save(|changes| {
            let mut numbers = HashMap::new();
            for (name, staged) in &staged {
                numbers.insert(name.as_str(), changes.add_asset(staged)?.0);
            }
            let scene = self.scene.clone().map_files(|_, file| match file {
                File::Saved(number) => Ok(number),
                File::New(name) => {
                    let number = numbers.get(name.as_str()).copied();
                    number.ok_or(Error::NotFound("file"))
                }
            })?;
            let saved = serde_json::to_value(&scene)?;
            changes.revise(project, expected, &saved, &record(&self.edit))?;
            let meshes = self.meshes.iter();
            let meshes = meshes.map(|(name, mesh)| (numbers[name.as_str()], mesh.clone()));
            Ok(Saved {
                scene,
                meshes: meshes.collect(),
            })
        })
    }
}
