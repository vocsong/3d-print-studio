//! Importing as a background job. The project and its files appear together at the end.

use crate::{
    Format, Worker,
    read::{MAX_OUTPUT_BYTES, Request, title},
    worker::{nonsense, open_output},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io::Read,
};
use studio_core::{AssetId, Changes, Error, Job, JobId, RunningJob, StagedAsset, Store};
use studio_mesh::Unit;
use studio_scene::Scene;

/// The kind of job this is.
pub const IMPORT: &str = "import";

#[derive(Serialize, Deserialize)]
struct Payload {
    file: i64,
    unit: Unit,
}

/// What a finished import is waiting to save.
pub struct Imported {
    original: AssetId,
    title: String,
    scene: Scene<String>,
    files: BTreeMap<String, StagedAsset>,
}

/// Keeps a copy of the file and queues a job to read it. `unit` only matters for STL files.
pub fn queue_import(
    store: &Store,
    file: &mut dyn Read,
    file_name: &str,
    unit: Unit,
) -> Result<JobId, Error> {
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
        };
        changes.queue_job(IMPORT, &serde_json::to_value(payload)?)
    })
}

fn unsupported() -> Error {
    Error::Job("Studio opens STL, STEP, 3MF, GLB and glTF files.".to_owned())
}

/// The name of the file an import job reads.
pub fn import_file_name(store: &Store, job: &Job) -> Result<String, Error> {
    let payload: Payload = serde_json::from_value(job.payload.clone())?;
    Ok(store.asset(AssetId(payload.file))?.filename)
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
    let (mut scene, folder) = worker.run(request, &input, job.folder, || job.check())?;

    // Only the library knows which file this was.
    for import in &mut scene.imports {
        import.file = None;
    }
    let mut files = BTreeMap::new();
    let mut left = MAX_OUTPUT_BYTES;
    let scene = scene.map_files(|name| {
        job.check()?;
        if let Entry::Vacant(entry) = files.entry(name.clone()) {
            let kind = match name.rsplit_once('.') {
                Some((_, "stl")) => "mesh",
                Some((_, "brep")) => "solid",
                Some((_, "png")) => "texture",
                _ => "texture corners",
            };
            // The worker keeps to this limit too, but its word isn't enough.
            let (file, size) = open_output(&folder, &name)?;
            left = left.checked_sub(size).ok_or_else(nonsense)?;
            entry.insert(store.stage(&mut file.take(size), &name, kind)?);
        }
        Ok::<_, Error>(name)
    })?;
    Ok(Imported {
        original: original.id,
        title: title(&original.filename),
        scene,
        files,
    })
}

/// Saves the import as a new project. The result says which one.
pub fn save_import(changes: &Changes<'_>, imported: Imported) -> Result<Value, Error> {
    let mut ids = BTreeMap::new();
    for (name, staged) in &imported.files {
        ids.insert(name.clone(), changes.add_asset(staged)?.0);
    }
    let mut scene = imported
        .scene
        .map_files(|name| ids.get(&name).copied().ok_or(Error::NotFound("file")))?;
    for import in &mut scene.imports {
        import.file = Some(imported.original.0);
    }
    let operation = json!({ "operation": IMPORT, "file": imported.original.0 });
    let project =
        changes.create_project(&imported.title, &serde_json::to_value(scene)?, &operation)?;
    Ok(json!({ "project": project.0 }))
}
