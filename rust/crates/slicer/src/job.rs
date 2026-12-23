//! Slicing as a background job. The result is saved with the version of the project it's from, so it
//! stays clear what was sliced.

use crate::{
    archive::{Given, Opened, Summary, check, open_slice},
    engine::{Engine, Names, Profile},
    hash, input,
    plan::{left_out, obstacles, parts},
    run,
    sandbox::{Limits, remove_container},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};
use studio_core::{AssetId, Changes, Error, Job, JobId, ProjectId, RunningJob, StagedAsset, Store};
use studio_edit::input_name;
use studio_mesh::{Mesh, Transform, Unit};
use studio_scene::Scene;
use studio_worker::{Failure, Output, Worker, nonsense};

/// The kind of job this is.
pub const SLICE: &str = "slice";

/// Long enough for a full plate.
const TIME: Duration = Duration::from_secs(20 * 60);
/// For reading everything back afterwards.
const EXTRA_TIME: Duration = Duration::from_secs(5 * 60);
const MEMORY: usize = 6 * 1024 * 1024 * 1024;
const OUTPUT: u64 = 2 * 1024 * 1024;
/// Bambu Studio can't handle long paths, and makes long ones itself.
const LONGEST_PATH: usize = 100;

/// What to slice, and how.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceRequest {
    pub project: i64,
    pub revision: i64,
    /// A plate's id.
    pub plate: String,
    /// A profile's id, and its hash when the user looked at it.
    pub profile: String,
    pub hash: String,
    /// The user agreed that the print leaves things out.
    pub accepted: bool,
    /// What people call it, such as "Lamp, Plate 1".
    pub name: String,
}

/// Which settings were used, and where they came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsedProfile {
    pub id: String,
    pub label: String,
    pub material: String,
    pub bed: String,
    pub nozzle: f64,
    pub layer: f64,
    pub presets: Names,
    pub hash: String,
    pub sources: std::collections::BTreeMap<String, String>,
}

impl UsedProfile {
    pub(crate) fn new(profile: &Profile) -> Self {
        Self {
            id: profile.id.clone(),
            label: profile.label.clone(),
            material: profile.material.clone(),
            bed: profile.bed.clone(),
            nozzle: profile.nozzle,
            layer: profile.layer,
            presets: profile.presets.clone(),
            hash: profile.hash.clone(),
            sources: profile.sources.clone(),
        }
    }
}

/// What came out of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slice<F> {
    /// The sliced file, a 3MF with instructions for the printer in it.
    pub file: F,
    pub summary: Summary,
    pub profile: UsedProfile,
    /// The slicer's version, and which build of it.
    pub version: String,
    pub variant: String,
    /// The slicer's usual remarks.
    pub notes: Vec<String>,
    /// Fingerprints of what went in and of the instructions that came out.
    pub input_hash: String,
    pub instructions_hash: String,
}

#[derive(Serialize, Deserialize)]
struct Part {
    mesh: i64,
    place: Transform,
    name: String,
}

#[derive(Serialize, Deserialize)]
struct Request {
    /// Where Bambu Studio is, if that isn't the usual place.
    folder: Option<PathBuf>,
    profile: String,
    hash: String,
    parts: Vec<Part>,
    /// An empty folder to work in.
    stage: PathBuf,
    container: String,
}

pub fn queue_slice(store: &Store, request: &SliceRequest) -> Result<JobId, Error> {
    store.save(|changes| changes.queue_job(SLICE, &serde_json::to_value(request)?))
}

pub fn slice_request(job: &Job) -> Result<SliceRequest, Error> {
    Ok(serde_json::from_value(job.payload.clone())?)
}

/// What a finished job made.
pub fn slice_result(job: &Job) -> Result<Slice<i64>, Error> {
    let result = job.result.clone().ok_or(Error::NotFound("slice"))?;
    Ok(serde_json::from_value(result)?)
}

/// A finished slice that isn't saved yet.
pub struct Sliced {
    pub(crate) slice: Slice<String>,
    pub(crate) file: StagedAsset,
}

/// Removes what a run leaves behind, even if it was stopped halfway.
struct Traces {
    stage: PathBuf,
    container: String,
    /// If it couldn't be in the job's own folder.
    _elsewhere: Option<tempfile::TempDir>,
}

impl Drop for Traces {
    fn drop(&mut self) {
        // A slicer that was just stopped needs a moment to let go of its files.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.stage).is_ok() || !self.stage.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        remove_container(&self.container);
    }
}

pub(crate) fn refused(failure: Failure) -> Error {
    match failure {
        Failure::Refused(reason) => Error::Job(reason),
        Failure::Io(error) => error.into(),
    }
}

/// Opens a sliced file from the library. If anything in it changed since it was saved, that fails.
pub fn read_slice(store: &Store, file: AssetId) -> Result<Opened, Error> {
    open_slice(&store.read_asset(file)?).map_err(refused)
}

/// Looks for the slicer. `folder` is where Bambu Studio is, if that isn't the usual place.
pub fn find_slicer(folder: Option<&Path>) -> Result<Engine, Error> {
    Engine::find(folder).map_err(refused)
}

/// The slow part. Changes nothing in the library.
pub fn slice(
    store: &Store,
    job: &RunningJob<'_>,
    worker: &Worker,
    folder: Option<&Path>,
) -> Result<Sliced, Error> {
    let request = slice_request(job.job)?;
    let scene = store.revision(ProjectId(request.project), request.revision)?;
    let scene: Scene<i64> = serde_json::from_value(scene.scene)?;
    scene
        .check()
        .map_err(|error| Error::Job(error.to_string()))?;
    let plate = scene.plates.iter().find(|plate| plate.id == request.plate);
    let plate = plate.ok_or(Error::NotFound("plate"))?;
    // The screen checked all this already, but the slicer could have been updated since.
    let engine = find_slicer(folder)?;
    let profile = engine.profile(&request.profile);
    let profile = profile.filter(|profile| profile.hash == request.hash);
    let profile = profile.ok_or_else(|| {
        let text = "The settings changed since you looked at them. Look again, then slice.";
        Error::Job(text.to_owned())
    })?;
    if let Some(obstacle) = obstacles(&scene, plate, profile).into_iter().next() {
        return Err(Error::Job(obstacle));
    }
    if !request.accepted && !left_out(&scene, plate, profile).is_empty() {
        let text = "The print leaves something out. Look at the plate again and agree with that.";
        return Err(Error::Job(text.to_owned()));
    }

    let mut inputs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut wanted = Vec::new();
    for part in parts(&scene, plate) {
        job.check()?;
        let name = input_name(part.mesh);
        if inputs.iter().all(|(known, _)| *known != name) {
            inputs.push((name, store.read_asset(AssetId(part.mesh))?));
        }
        wanted.push(Part {
            mesh: part.mesh,
            place: part.transform,
            name: part.name.clone(),
        });
    }
    let expected: usize = parts(&scene, plate).len();
    let (stage, elsewhere) = stage(job.folder)?;
    let traces = Traces {
        stage: stage.clone(),
        container: container_name(),
        _elsewhere: elsewhere,
    };
    let task = Request {
        folder: folder.map(Path::to_owned),
        profile: request.profile,
        hash: request.hash,
        parts: wanted,
        stage,
        container: traces.container.clone(),
    };
    let mut worker = worker.clone();
    worker.limits.time = TIME + EXTRA_TIME;
    let inputs: Vec<_> = inputs.iter().map(|(n, b)| (n.as_str(), &b[..])).collect();
    let (slice, mut made): (Slice<String>, _) =
        worker.run(SLICE, &task, &inputs, job.folder, || job.check())?;
    drop(traces);
    let right = slice.summary.parts == expected
        && slice.summary.layers > 0
        && slice.profile.hash == task.hash
        && slice.version == engine.version
        && studio_worker::library_kind(&slice.file) == Some("slice");
    if !right {
        return Err(nonsense());
    }
    let bytes = made.read(&slice.file)?;
    let file = store.stage(&mut &bytes[..], "plate.gcode.3mf", "slice")?;
    Ok(Sliced { slice, file })
}

pub fn save_slice(changes: &Changes<'_>, sliced: Sliced) -> Result<Value, Error> {
    let Sliced { slice, file } = sliced;
    let slice = Slice {
        file: changes.add_asset(&file)?.0,
        summary: slice.summary,
        profile: slice.profile,
        version: slice.version,
        variant: slice.variant,
        notes: slice.notes,
        input_hash: slice.input_hash,
        instructions_hash: slice.instructions_hash,
    };
    Ok(serde_json::to_value(slice)?)
}

/// The way people write a path. Windows has a longer form, `\\?\C:\…`, that the library uses. It
/// doesn't allow the slashes that Bambu Studio puts in.
fn ordinary(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    // Not on a network drive or anything else that needs the longer form.
    let drive = text
        .split_once(r":\")
        .is_some_and(|(drive, _)| drive.len() == 1);
    (drive || !cfg!(windows)).then(|| PathBuf::from(text))
}

/// A folder for the slicer, close enough to the top of the drive.
fn stage(folder: &Path) -> io::Result<(PathBuf, Option<tempfile::TempDir>)> {
    let usable = |folder: &Path| {
        let stage = ordinary(folder)?.join("slicer");
        (stage.as_os_str().len() <= LONGEST_PATH).then_some(stage)
    };
    if let Some(stage) = usable(folder) {
        return Ok((stage, None));
    }
    let elsewhere = tempfile::Builder::new().prefix("studio-").tempdir()?;
    match usable(elsewhere.path()) {
        Some(stage) => Ok((stage, Some(elsewhere))),
        None => Err(io::ErrorKind::InvalidFilename.into()),
    }
}

/// No two runs may have the same one, not even of two libraries.
fn container_name() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let time = time.map_or(0, |time| time.as_nanos());
    format!("vocs.slice.{}.{count}.{time:x}", std::process::id())
}

/// The helper's side.
pub fn work(request: Value, folder: &Path, output: &mut Output) -> Result<Value, Failure> {
    let Request {
        folder: slicer,
        profile,
        hash: expected,
        parts,
        stage,
        container,
    } = serde_json::from_value(request)?;
    let engine = Engine::find(slicer.as_deref())?;
    let profile = engine.profile(&profile);
    let profile = profile.filter(|profile| profile.hash == expected);
    let profile = profile.ok_or_else(|| Failure::refused("The slicer's settings changed."))?;

    let mut meshes: HashMap<i64, Arc<Mesh>> = HashMap::new();
    let mut placed = Vec::new();
    for part in parts {
        let mesh = match meshes.get(&part.mesh) {
            Some(mesh) => mesh.clone(),
            None => {
                let bytes = fs::read(folder.join(input_name(part.mesh)))?;
                let mesh = Mesh::from_stl(&bytes, Unit::Millimetre).map_err(Failure::refused)?;
                let mesh = Arc::new(mesh);
                meshes.insert(part.mesh, mesh.clone());
                mesh
            }
        };
        let mesh = mesh.placed(&part.place).map_err(Failure::refused)?;
        placed.push((part.name, mesh));
    }
    let given = placed.iter().map(|(_, mesh)| Given {
        triangles: mesh.triangles().len(),
        bounds: mesh.bounds(),
    });
    let given: Vec<_> = given.collect();
    let input = input::write(&placed);
    drop((placed, meshes));

    fs::create_dir(&stage)?;
    let limits = Limits {
        time: TIME,
        memory: MEMORY,
        output: OUTPUT,
    };
    let (file, report, notes) = run::slice(&engine, profile, &input, &stage, &container, &limits)?;
    let (summary, instructions_hash, _) = check(&file, &report, profile, &given, &engine.version)?;
    // It can be large, and nobody needs it any more.
    let _ = fs::remove_dir_all(&stage);
    let slice = Slice {
        file: output.put(&file, "gcode")?,
        summary,
        profile: UsedProfile::new(profile),
        version: engine.version.clone(),
        variant: engine.variant.clone(),
        notes,
        input_hash: hash(&input),
        instructions_hash,
    };
    Ok(serde_json::to_value(slice)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_slicer_gets_a_short_ordinary_path() {
        let near = |folder: &str| stage(Path::new(folder)).unwrap();
        let (stage, elsewhere) = near(r"\\?\C:\Studio\work\1");
        assert_eq!(stage, Path::new(r"C:\Studio\work\1\slicer"));
        assert!(elsewhere.is_none());
        let long = format!(r"C:\{}\work\1", "very long name ".repeat(8));
        for folder in [&long[..], r"\\?\UNC\server\share\work\1", r"\\server\share"] {
            let (stage, elsewhere) = near(folder);
            let elsewhere = elsewhere.unwrap();
            assert!(stage.starts_with(elsewhere.path()) && elsewhere.path().exists());
        }
    }

    #[test]
    fn every_run_has_its_own_name() {
        let names: std::collections::BTreeSet<_> = (0..100).map(|_| container_name()).collect();
        assert_eq!(names.len(), 100);
        // Windows allows 64 characters.
        assert!(names.iter().all(|name| name.len() <= 64));
    }
}
