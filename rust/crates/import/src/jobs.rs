//! Importing as a background job. The project and its files appear together at the end.

use crate::{
    Format,
    read::{INPUT, Request, title},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io::Read,
};
use studio_core::{AssetId, Changes, Error, Job, JobId, ProjectId, RunningJob, StagedAsset, Store};
use studio_mesh::{Mesh, Unit};
use studio_scene::{FileKind, Origin, Scene};
use studio_worker::{Worker, library_kind, nonsense};

/// The kind of job this is.
pub const IMPORT: &str = "import";

#[derive(Serialize, Deserialize)]
struct Payload {
    file: i64,
    unit: Unit,
    into: Option<Place>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<Origin>,
}

/// Where in an existing project an import goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub project: i64,
    /// For files that don't have several plates of their own.
    pub plate: String,
}

/// What a finished import is waiting to save.
pub struct Imported {
    original: AssetId,
    title: String,
    scene: Scene<String>,
    files: BTreeMap<String, StagedAsset>,
    into: Option<Place>,
    origin: Option<Origin>,
}

/// Keeps a copy of the file and queues a job to read it. `unit` only matters for STL files. It
/// becomes a new project unless `into` names one. `origin` stays with it.
pub fn queue_import(
    store: &Store,
    file: &mut dyn Read,
    file_name: &str,
    unit: Unit,
    into: Option<Place>,
    origin: Option<Origin>,
) -> Result<JobId, Error> {
    if is_sliced(file_name) {
        return Err(Error::Job(
            "This file is already sliced, so there's no model in it to work on. You can keep it \
             under History, with the print files."
                .to_owned(),
        ));
    }
    let format = Format::of(file_name).ok_or_else(unsupported)?;
    let limit = format.max_bytes();
    let staged = store.stage(&mut file.take(limit + 1), file_name, "original")?;
    if staged.size() > limit {
        return Err(Error::Job(format!(
            "The file is too large. This kind can be up to {} MiB.",
            limit / 1024 / 1024
        )));
    }
    store.save(|changes| {
        let payload = Payload {
            file: changes.add_asset(&staged)?.0,
            unit,
            into,
            origin,
        };
        changes.queue_job(IMPORT, &serde_json::to_value(payload)?)
    })
}

/// Whether a file has instructions for a printer in it, going by its name.
pub fn is_sliced(file_name: &str) -> bool {
    let name = file_name.to_lowercase();
    name.ends_with(".gcode") || name.ends_with(".gcode.3mf")
}

fn unsupported() -> Error {
    Error::Job("Studio opens STL, STEP, 3MF, GLB and glTF files.".to_owned())
}

/// What an import job was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRequest {
    pub file_name: String,
    pub into: Option<Place>,
}

impl ImportRequest {
    pub fn into_project(&self) -> Option<ProjectId> {
        Some(ProjectId(self.into.as_ref()?.project))
    }
}

pub fn import_request(store: &Store, job: &Job) -> Result<ImportRequest, Error> {
    let payload: Payload = serde_json::from_value(job.payload.clone())?;
    Ok(ImportRequest {
        file_name: store.asset(AssetId(payload.file))?.filename,
        into: payload.into,
    })
}

/// The file that an import reads, and the project that it's for or that it made.
pub fn import_links(job: &Job) -> Result<(AssetId, Option<ProjectId>), Error> {
    let payload: Payload = serde_json::from_value(job.payload.clone())?;
    let made = job.result.as_ref();
    let made = made.and_then(|result| result["project"].as_i64());
    let project = payload.into.map(|place| place.project).or(made);
    Ok((AssetId(payload.file), project.map(ProjectId)))
}

/// The slow part. Changes nothing in the library.
pub fn import(store: &Store, job: &RunningJob<'_>, worker: &Worker) -> Result<Imported, Error> {
    let payload: Payload = serde_json::from_value(job.job.payload.clone())?;
    let original = store.asset(AssetId(payload.file))?;
    let request = Request {
        format: Format::of(&original.filename).ok_or_else(unsupported)?,
        file_name: original.filename.clone(),
        unit: payload.unit,
    };
    let input = store.read_asset(original.id)?;
    let (mut scene, mut made): (Scene<String>, _) =
        worker.run(IMPORT, &request, &[(INPUT, &input)], job.folder, || {
            job.check()
        })?;
    studio_edit::check_limits(&scene).map_err(|error| Error::Job(error.to_string()))?;

    // Only the library knows which file this was.
    for import in &mut scene.imports {
        (import.file, import.origin) = (None, None);
    }
    let mut files = BTreeMap::new();
    let mut meshes = BTreeMap::new();
    let mut scene = scene.map_files(|kind, name| {
        job.check()?;
        if library_kind(&name) != Some(kind.name()) {
            return Err(nonsense());
        }
        if let Entry::Vacant(entry) = files.entry(name.clone()) {
            let bytes = made.read(&name)?;
            if kind == FileKind::Mesh {
                let mesh = Mesh::from_stl(&bytes, Unit::Millimetre);
                meshes.insert(name.clone(), mesh.map_err(|_| nonsense())?);
            }
            entry.insert(store.stage(&mut &bytes[..], &name, kind.name())?);
        }
        Ok::<_, Error>(name)
    })?;
    // What it says about a shape has to be true too.
    let generated = payload
        .origin
        .as_ref()
        .is_some_and(|origin| origin.generated);
    for object in &mut scene.objects {
        job.check()?;
        object.size_unknown |= generated;
        if !object.describes(&meshes[&object.mesh]) {
            return Err(nonsense());
        }
    }
    Ok(Imported {
        original: original.id,
        title: title(&original.filename),
        scene,
        files,
        into: payload.into,
        origin: payload.origin,
    })
}

/// Saves the import as a new project, or adds it to the one it was meant for. The result says
/// which.
pub fn save_import(changes: &Changes<'_>, imported: Imported) -> Result<Value, Error> {
    let mut ids = BTreeMap::new();
    for (name, staged) in &imported.files {
        ids.insert(name.clone(), changes.add_asset(staged)?.0);
    }
    let mut scene = imported
        .scene
        .map_files(|_, name| ids.get(&name).copied().ok_or(Error::NotFound("file")))?;
    for import in &mut scene.imports {
        import.file = Some(imported.original.0);
        import.origin.clone_from(&imported.origin);
    }
    let operation = json!({ "operation": IMPORT, "file": imported.original.0 });
    if let Some(place) = imported.into {
        return add_to_project(changes, &place, scene, &operation);
    }
    if scene.filaments.is_empty() {
        // Something to print and paint with, as in any other new project.
        scene.filaments = Scene::<i64>::blank().filaments;
    }
    let project =
        changes.create_project(&imported.title, &serde_json::to_value(scene)?, &operation)?;
    Ok(json!({ "project": project.0 }))
}

/// Adding never undoes anything, so it's fine if the project changed while the file was read.
fn add_to_project(
    changes: &Changes<'_>,
    place: &Place,
    new: Scene<i64>,
    operation: &Value,
) -> Result<Value, Error> {
    let id = ProjectId(place.project);
    let project = changes.project(id)?;
    let scene = changes.revision(id, project.current_revision)?.scene;
    let mut scene: Scene<i64> = serde_json::from_value(scene)?;
    // The plate may be gone by now.
    let plate = scene
        .plates
        .iter()
        .position(|plate| plate.id == place.plate);
    scene.take_in(new, plate.unwrap_or(0));
    studio_edit::check_limits(&scene).map_err(|error| Error::Job(error.to_string()))?;
    let scene = serde_json::to_value(scene)?;
    changes.revise(id, project.current_revision, &scene, operation)?;
    Ok(json!({ "project": id.0, "added": true }))
}
