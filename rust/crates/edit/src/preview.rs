//! The app's side of an edit that changes shapes: trying it out, then saving it.

use crate::{
    EDIT, Edit, EditError, EditRequest, Edited, File, FindMesh, Note, check_limits, input_name,
    reshape, workshop::ReadOnly,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry},
    convert::Infallible,
    sync::Arc,
};
use studio_core::{AssetId, Error, ProjectId, Store};
use studio_mesh::{Mesh, Unit};
use studio_scene::{FileKind, Object, Scene};
use studio_worker::{Worker, library_kind, nonsense};

/// How many bytes say where a picture sits on one triangle.
const PLACE_BYTES: usize = 24;

/// What an edit would make. It's only in memory until it's saved, so trying things out leaves
/// nothing behind.
pub struct Preview {
    pub scene: Scene<File>,
    /// What else the user should know.
    pub notes: Vec<Note>,
    /// The new meshes, by the names the scene has for them.
    pub meshes: HashMap<String, Arc<Mesh>>,
    changed: Vec<u32>,
    edit: Edit,
    files: BTreeMap<String, Arc<Vec<u8>>>,
}

/// What [`Preview::save`] saved.
pub struct Saved {
    pub scene: Scene<i64>,
    /// The new meshes, by their numbers in the library.
    pub meshes: HashMap<i64, Arc<Mesh>>,
    /// Where pictures sit on meshes, if that's new.
    pub places: HashMap<i64, Arc<Vec<u8>>>,
}

/// How a version remembers the edit that made it. Lists of painted triangles are left out, because
/// they can be long and the version has the result.
pub fn record(edit: &Edit) -> Value {
    let mut edit = edit.clone();
    edit.forget_triangles();
    json!({ "operation": "edit", "edit": edit })
}

fn all_saved(scene: Scene<i64>) -> Scene<File> {
    let saved = scene.map_files(|_, file| Ok::<_, Infallible>(File::Saved(file)));
    saved.unwrap_or_else(|never| match never {})
}

/// The objects that are new, or not as they were.
fn changed(old: &Scene<File>, new: &Scene<File>) -> Vec<u32> {
    let same = |object: &&Object<File>| old.objects.iter().all(|before| before != *object);
    let changed = new.objects.iter().filter(same);
    changed.map(|object| object.id).collect()
}

fn failed(error: impl ToString) -> Error {
    Error::Job(error.to_string())
}

impl Preview {
    /// Does an edit that doesn't need the helper, on the spot. See [`Edit::needs_helper`].
    pub fn quick(
        scene: &Scene<i64>,
        edit: Edit,
        mesh: FindMesh<'_, i64>,
    ) -> Result<Self, EditError> {
        let (new, notes) = reshape(scene, &edit, &mut ReadOnly(mesh))?;
        let (old, scene) = (all_saved(scene.clone()), all_saved(new));
        Ok(Self {
            changed: changed(&old, &scene),
            scene,
            notes,
            meshes: HashMap::new(),
            edit,
            files: BTreeMap::new(),
        })
    }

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
        let old = old.map_files(|kind, file| {
            known.insert((kind, file));
            Ok::<_, Error>(File::Saved(file))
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
                        entry.insert(Arc::new(bytes));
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
            changed: changed(&old, &scene),
            scene,
            notes,
            meshes,
            edit,
            files,
        })
    }

    /// The objects that are new, or not as they were.
    pub fn changed(&self) -> &[u32] {
        &self.changed
    }

    /// A new file, by the name the scene has for it.
    pub fn file(&self, name: &str) -> Option<&Arc<Vec<u8>>> {
        self.files.get(name)
    }

    /// Saves it as a new version, but only if `expected` is still the latest one.
    pub fn save(&self, store: &Store, project: ProjectId, expected: i64) -> Result<Saved, Error> {
        let mut staged = Vec::new();
        for (name, bytes) in &self.files {
            let mut bytes = &bytes[..];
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
            let places = self
                .files
                .iter()
                .filter(|(name, _)| library_kind(name) == Some(FileKind::PicturePlaces.name()));
            let places = places.map(|(name, bytes)| (numbers[name.as_str()], bytes.clone()));
            Ok(Saved {
                scene,
                meshes: meshes.collect(),
                places: places.collect(),
            })
        })
    }
}
