//! Edits that change shapes, done by the helper process.

use crate::{Edit, EditError, Note, Result, Workshop, reshape};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use studio_mesh::{Mesh, Unit};
use studio_scene::Scene;
use studio_worker::{Failure, Output};

/// The kind of task this is.
pub const EDIT: &str = "edit";

/// A file that's in the library already, or one the edit made.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum File {
    Saved(i64),
    New(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditRequest {
    pub scene: Scene<i64>,
    pub edit: Edit,
}

/// What an edit made.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edited {
    pub scene: Scene<File>,
    /// What else the user should know.
    pub notes: Vec<Note>,
}

impl EditRequest {
    /// The library files the helper needs. Each goes in its folder under [`input_name`].
    pub fn files(&self) -> BTreeSet<i64> {
        let mut chosen = self.edit.objects();
        for plate in self.edit.whole_plates(&self.scene) {
            let mut plates = self.scene.plates.iter();
            if let Some(plate) = plates.find(|known| known.id == plate) {
                chosen.extend(&plate.objects);
            }
        }
        let objects = self.scene.objects.iter();
        let objects = objects.filter(|object| chosen.contains(&object.id));
        let pictures = self.edit.reads_pictures();
        objects
            .flat_map(|object| {
                let texture = object.texture.as_ref();
                let corners = texture.map(|texture| texture.corners);
                let picture = texture.filter(|_| pictures).map(|texture| texture.image);
                [Some(object.mesh), object.solid, corners, picture]
            })
            .flatten()
            .collect()
    }
}

pub fn input_name(file: i64) -> String {
    format!("file-{file}")
}

/// The helper's side of an edit.
pub fn work(
    request: Value,
    folder: &Path,
    output: &mut Output,
) -> std::result::Result<Value, Failure> {
    let request: EditRequest = serde_json::from_value(request)?;
    let scene = request
        .scene
        .map_files(|_, file| Ok::<_, Failure>(File::Saved(file)))?;
    let mut workshop = Folder {
        folder: folder.to_owned(),
        output,
        meshes: HashMap::new(),
        bytes: HashMap::new(),
        failure: None,
    };
    match reshape(&scene, &request.edit, &mut workshop) {
        Ok((scene, notes)) => Ok(serde_json::to_value(Edited { scene, notes })?),
        // A full disk isn't something about the edit.
        Err(error) => Err(workshop.failure.unwrap_or_else(|| Failure::refused(error))),
    }
}

struct Folder<'a> {
    folder: PathBuf,
    output: &'a mut Output,
    meshes: HashMap<File, Arc<Mesh>>,
    /// Files made on the way, in case a later step needs them.
    bytes: HashMap<File, Vec<u8>>,
    failure: Option<Failure>,
}

impl Folder<'_> {
    fn read(&mut self, file: &File) -> Result<Vec<u8>> {
        if let Some(bytes) = self.bytes.get(file) {
            return Ok(bytes.clone());
        }
        let File::Saved(number) = file else {
            return Err(EditError::new("A shape is missing."));
        };
        let bytes = fs::read(self.folder.join(input_name(*number)));
        bytes.map_err(|error| {
            self.failure = Some(error.into());
            EditError::new("A shape couldn't be read.")
        })
    }

    fn write(&mut self, bytes: Vec<u8>, kind: &str) -> Result<File> {
        match self.output.put(&bytes, kind) {
            Ok(name) => {
                let file = File::New(name);
                self.bytes.insert(file.clone(), bytes);
                Ok(file)
            }
            Err(failure) => {
                let reason = match &failure {
                    Failure::Refused(reason) => reason.clone(),
                    Failure::Io(_) => "The result couldn't be written.".to_owned(),
                };
                self.failure = Some(failure);
                Err(EditError::new(reason))
            }
        }
    }
}

impl Workshop<File> for Folder<'_> {
    fn mesh(&mut self, file: &File) -> Result<Arc<Mesh>> {
        if let Some(mesh) = self.meshes.get(file) {
            return Ok(mesh.clone());
        }
        let mesh = Arc::new(Mesh::from_stl(&self.read(file)?, Unit::Millimetre)?);
        self.meshes.insert(file.clone(), mesh.clone());
        Ok(mesh)
    }

    fn add_mesh(&mut self, mesh: Mesh) -> Result<File> {
        let file = self.write(mesh.to_stl(), "stl")?;
        self.meshes.insert(file.clone(), Arc::new(mesh));
        Ok(file)
    }

    fn solid(&mut self, file: &File) -> Result<studio_cad::Solid> {
        let mut solids = studio_cad::Solid::from_brep(&self.read(file)?)?;
        match solids.len() {
            1 => Ok(solids.remove(0)),
            _ => Err(EditError::new("The exact shape is damaged.")),
        }
    }

    fn add_solid(&mut self, solid: &studio_cad::Solid) -> Result<File> {
        self.write(solid.to_brep()?, "brep")
    }

    fn bytes(&mut self, file: &File) -> Result<Vec<u8>> {
        self.read(file)
    }

    fn add_bytes(&mut self, bytes: Vec<u8>) -> Result<File> {
        self.write(bytes, "uv")
    }
}
