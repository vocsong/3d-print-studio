//! What can be exported, and how the helper does it.

use crate::{
    glb::{self, Picture, Shown},
    step, threemf,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::Path,
    sync::Arc,
};
use studio_cad::Solid;
use studio_edit::input_name;
use studio_mesh::{Mesh, Role, Unit};
use studio_scene::{Object, Scene};
use studio_worker::{Failure, Output};

/// The kind of task this is.
pub const EXPORT: &str = "export";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "snake_case", deny_unknown_fields)]
pub enum Export {
    /// One plate, or all of them, with everything Studio needs to go on with it.
    ThreeMf { plate: Option<String> },
    /// Only the shapes, together in one file.
    Stl { objects: Vec<u32> },
    /// Exact shapes, for other CAD programs.
    Step { objects: Vec<u32> },
    /// To show them, with colours and pictures.
    Glb { objects: Vec<u32> },
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub scene: Scene<i64>,
    pub export: Export,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Reply {
    pub file: String,
    pub notes: Vec<String>,
}

impl Export {
    /// How the file's name ends.
    pub fn ending(&self) -> &'static str {
        match self {
            Self::ThreeMf { .. } => "3mf",
            Self::Stl { .. } => "stl",
            Self::Step { .. } => "step",
            Self::Glb { .. } => "glb",
        }
    }

    fn objects<'a, F>(&self, scene: &'a Scene<F>) -> Vec<&'a Object<F>> {
        let on_plate = |id: u32| {
            let mut plates = scene.plates.iter();
            plates.find(|plate| plate.objects.contains(&id))
        };
        let wanted = |object: &&Object<F>| match self {
            Self::ThreeMf { plate: None } => true,
            Self::ThreeMf { plate: Some(plate) } => {
                on_plate(object.id).is_some_and(|found| found.id == *plate)
            }
            Self::Stl { objects } | Self::Step { objects } | Self::Glb { objects } => {
                objects.contains(&object.id)
            }
        };
        scene.objects.iter().filter(wanted).collect()
    }

    /// The library files the helper needs.
    pub(crate) fn files(&self, scene: &Scene<i64>) -> BTreeSet<i64> {
        let mut files = BTreeSet::new();
        for object in self.objects(scene) {
            match self {
                Self::Step { .. } => files.extend(object.solid),
                Self::ThreeMf { .. } | Self::Stl { .. } => drop(files.insert(object.mesh)),
                Self::Glb { .. } => {
                    files.insert(object.mesh);
                    let texture = object.texture.as_ref();
                    files.extend(
                        texture
                            .map(|texture| [texture.image, texture.corners])
                            .into_iter()
                            .flatten(),
                    );
                }
            }
        }
        files
    }
}

/// The library files in the helper's folder.
struct Files<'a> {
    folder: &'a Path,
    meshes: HashMap<i64, Arc<Mesh>>,
    pictures: HashMap<i64, Arc<Vec<u8>>>,
}

impl Files<'_> {
    fn bytes(&self, file: i64) -> Result<Vec<u8>, Failure> {
        Ok(fs::read(self.folder.join(input_name(file)))?)
    }

    fn mesh(&mut self, file: i64) -> Result<Arc<Mesh>, Failure> {
        if let Some(mesh) = self.meshes.get(&file) {
            return Ok(mesh.clone());
        }
        let mesh = Mesh::from_stl(&self.bytes(file)?, Unit::Millimetre);
        let mesh = Arc::new(mesh.map_err(Failure::refused)?);
        self.meshes.insert(file, mesh.clone());
        Ok(mesh)
    }

    fn picture(&mut self, file: i64) -> Result<Arc<Vec<u8>>, Failure> {
        if let Some(picture) = self.pictures.get(&file) {
            return Ok(picture.clone());
        }
        let picture = Arc::new(self.bytes(file)?);
        self.pictures.insert(file, picture.clone());
        Ok(picture)
    }

    fn solid(&self, file: i64) -> Result<Solid, Failure> {
        let mut solids = Solid::from_brep(&self.bytes(file)?).map_err(Failure::refused)?;
        match solids.len() {
            1 => Ok(solids.remove(0)),
            _ => Err(Failure::refused("The exact shape is damaged.")),
        }
    }
}

/// The helper's side of an export.
pub fn work(request: Value, folder: &Path, output: &mut Output) -> Result<Value, Failure> {
    let Request { scene, export } = serde_json::from_value(request)?;
    let mut files = Files {
        folder,
        meshes: HashMap::new(),
        pictures: HashMap::new(),
    };
    let mut objects = export.objects(&scene);
    if objects.is_empty() {
        return Err(Failure::refused("There's nothing to export."));
    }
    let left_out = leave_out(&export, &mut objects);
    let bytes = match &export {
        Export::ThreeMf { plate } => {
            threemf::write(&scene, plate.as_deref(), &mut |file| files.mesh(*file))?
        }
        Export::Stl { .. } => {
            let mut placed = Vec::new();
            for object in &objects {
                let mesh = files.mesh(object.mesh)?.placed(&object.transform);
                placed.push(mesh.map_err(Failure::refused)?);
            }
            Mesh::all_to_stl(&placed)
        }
        Export::Step { .. } => step::write(&objects, &mut |file| files.solid(*file))?,
        Export::Glb { .. } => {
            let mut parts = Vec::new();
            for object in &objects {
                let mesh = files.mesh(object.mesh)?;
                let picture = match &object.texture {
                    None => None,
                    Some(texture) => Some(Picture {
                        png: files.picture(texture.image)?,
                        places: files.bytes(texture.corners)?,
                        sampler: texture.sampler,
                    }),
                };
                // Six numbers of four bytes for each triangle.
                let picture = picture.filter(|p| p.places.len() == mesh.triangles().len() * 24);
                parts.push(Shown {
                    object,
                    mesh,
                    picture,
                });
            }
            glb::write(&scene, &parts)
        }
    };
    let reply = Reply {
        file: output.put(&bytes, export.ending())?,
        notes: notes(&export, &objects, &left_out),
    };
    Ok(serde_json::to_value(reply)?)
}

/// Except for a 3MF, nothing in a file says that a part doesn't print. Cut-outs and parts that are
/// switched off would come out as solid pieces, so they stay out, unless there's nothing else.
/// Returns their names.
fn leave_out<F>(export: &Export, objects: &mut Vec<&Object<F>>) -> Vec<String> {
    let says_so = matches!(export, Export::ThreeMf { .. });
    if says_so || !objects.iter().any(|object| object.printable) {
        return Vec::new();
    }
    let out = objects.extract_if(.., |object| !object.printable);
    out.map(|object| object.name.clone()).collect()
}

/// What the user should know about what isn't in the file.
fn notes<F>(export: &Export, objects: &[&Object<F>], left_out: &[String]) -> Vec<String> {
    let any = |has: fn(&Object<F>) -> bool| objects.iter().any(|object| has(object));
    let mut notes = Vec::new();
    match left_out {
        [] => {}
        [one] => notes.push(format!("{one} doesn't print, so it isn't in the file.")),
        [one, others @ ..] => notes.push(format!(
            "{one} and {} more parts don't print, so they aren't in the file.",
            others.len()
        )),
    }
    let mut note = |applies: bool, text: &str| notes.extend(applies.then(|| text.to_owned()));
    match export {
        Export::ThreeMf { .. } => {
            note(
                any(|object| object.solid.is_some()),
                "Exact CAD shapes are in it as triangles. Export STEP to keep them exact.",
            );
            note(
                any(|object| object.texture.is_some()),
                "Pictures on parts aren't in it. Export GLB to keep those.",
            );
            note(
                any(|object| !object.support_paint.is_empty() || !object.seam_paint.is_empty()),
                "Only Studio can read the support and seam paint in it.",
            );
            note(
                any(|object| !object.vendor_paint.is_empty()),
                "The paint from another slicer is still in it, but only Studio finds it there.",
            );
            note(
                any(|object| !object.printable),
                "Parts that don't print are switched off in it. A cut-out is only a switched-off \
                 part there, so it doesn't cut anything.",
            );
            note(
                threemf::has_many_colours(objects),
                "It has more colours than a 3MF file can hold. Other programs see nearly the same \
                 ones instead.",
            );
            note(
                any(|object| object.role != Role::Model && object.printable),
                "Supports and surfaces are ordinary parts in it, because Bambu Studio refuses anything else.",
            );
        }
        Export::Stl { .. } | Export::Step { .. } | Export::Glb { .. }
            if !any(|object| object.printable) =>
        {
            note(
                true,
                "It doesn't print in the project, but in this file it's an ordinary solid part.",
            );
        }
        Export::Stl { .. } | Export::Step { .. } => note(
            any(|object| {
                object.filament.is_some()
                    || object.colour.is_some()
                    || object.texture.is_some()
                    || object.painted() > 0
            }),
            "It only has the shape, without colours, filaments or paint.",
        ),
        Export::Glb { .. } => {}
    }
    notes
}
