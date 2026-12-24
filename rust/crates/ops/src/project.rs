//! One project with all its versions in one file, to take it to another computer. Sliced files and
//! prints stay behind, because those belong to a printer.

use crate::{
    Check,
    pack::{self, Entry, List, Reader, hex},
    refuse,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    fs::File,
    io::{Cursor, Read},
    path::Path,
};
use studio_core::{
    AssetId, Changes, Details, Error, Past, ProjectId, StagedAsset, Store, place_file,
};
use studio_mesh::{Bounds, Mesh, Transform, Unit};
use studio_scene::{FileKind, PLACE_BYTES, Scene};

#[cfg(test)]
pub(crate) mod tests;

/// What the names of these files end with.
pub const PROJECT_ENDING: &str = "studio-project";
const KIND: &str = "vocs-3d-studio-project";
const VERSION: u32 = 1;
const CONTENTS: &str = "project.json";
const FILES: &str = "files/";
/// More than thousands of versions take. All of it is in memory at once.
const MOST_CONTENTS: u64 = 512 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
struct About {
    /// Which Studio made it.
    studio: String,
    title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents {
    title: String,
    collection: Option<String>,
    tags: Vec<String>,
    /// The oldest first.
    versions: Vec<SavedVersion>,
    /// The files that the versions name, by the numbers that they have there.
    files: BTreeMap<i64, SavedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedVersion {
    created_at: String,
    operation: Value,
    scene: Scene<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedFile {
    sha256: String,
    name: String,
    kind: String,
}

fn nonsense() -> Error {
    refuse("There's something in this project that can't be right, so Studio left it out.")
}

fn stored(sha256: &str) -> String {
    format!("{FILES}{sha256}")
}

/// The files that a scene names, and what each is for.
pub(crate) fn files_of(scene: &Scene<i64>) -> BTreeSet<(i64, FileKind)> {
    let mut found = BTreeSet::new();
    let Ok(_) = scene.clone().map_files(|kind, file| {
        found.insert((file, kind));
        Ok::<_, Infallible>(())
    });
    found
}

/// Writes a project with everything that belongs to it. What's at `to` already is only replaced once
/// the new file is complete.
pub fn save_project(
    store: &Store,
    id: ProjectId,
    to: &Path,
    check: Check<'_>,
) -> Result<(), Error> {
    let project = store.project(id)?;
    let mut contents = Contents {
        title: project.title,
        collection: project.collection,
        tags: project.tags,
        versions: Vec::new(),
        files: BTreeMap::new(),
    };
    let mut sizes = BTreeMap::new();
    for past in store.past(id)? {
        check()?;
        let scene: Scene<i64> = serde_json::from_value(past.scene)?;
        for (file, _) in files_of(&scene) {
            if contents.files.contains_key(&file) {
                continue;
            }
            let asset = store.asset(AssetId(file))?;
            sizes.insert(asset.sha256.clone(), asset.size);
            let saved = SavedFile {
                sha256: asset.sha256,
                name: asset.filename,
                kind: asset.kind,
            };
            contents.files.insert(file, saved);
        }
        contents.versions.push(SavedVersion {
            created_at: past.created_at,
            operation: past.operation,
            scene,
        });
    }
    let sizes = sizes.into_iter();
    let files = sizes.map(|(sha256, size)| Entry {
        name: stored(&sha256),
        size,
        sha256,
    });
    let open = |file: &Entry| -> Result<Box<dyn Read>, Error> {
        Ok(Box::new(store.open_file(&file.sha256, file.size)?))
    };
    write(to, &contents, files.collect(), &open, check)
}

/// `open` finds the content of each of these files.
fn write(
    to: &Path,
    contents: &Contents,
    mut files: Vec<Entry>,
    open: pack::Open<'_>,
    check: Check<'_>,
) -> Result<(), Error> {
    let text = serde_json::to_vec(contents)?;
    if text.len() as u64 > MOST_CONTENTS {
        return Err(refuse(
            "This project has too many versions for one file. A backup has room for it.",
        ));
    }
    let first = Entry {
        name: CONTENTS.to_owned(),
        size: text.len() as u64,
        sha256: hex(&Sha256::digest(&text)),
    };
    files.insert(0, first);
    let about = About {
        studio: env!("CARGO_PKG_VERSION").to_owned(),
        title: contents.title.clone(),
    };
    let list = List {
        kind: KIND.to_owned(),
        version: VERSION,
        about,
        files,
    };
    let open = |file: &Entry| -> Result<Box<dyn Read>, Error> {
        if file.name == CONTENTS {
            return Ok(Box::new(Cursor::new(text.clone())));
        }
        open(file)
    };
    let write = |to: &mut File| pack::write(to, &list, &open, &|_, _| {}, check);
    place_file(to, write, check)
}

/// Adds the project in this file to the library, with all its versions. The file can come from
/// anyone, so it's checked like an import. If anything is wrong with it, nothing is added.
pub fn open_project(store: &Store, from: &Path, check: Check<'_>) -> Result<ProjectId, Error> {
    let (mut contents, staged) = unpack(store, from, check)?;
    look_over(store, &mut contents, &staged, check)?;
    check()?;
    store.save(|changes| add(changes, contents, &staged))
}

/// The files of a project, by their fingerprints. They're on the drive, but the library doesn't know
/// them yet.
type Staged = BTreeMap<String, StagedAsset>;

fn unpack(store: &Store, from: &Path, check: Check<'_>) -> Result<(Contents, Staged), Error> {
    let reader: Reader<About> = Reader::open(from, KIND, VERSION)?;
    let (mut contents, mut staged) = (None, Staged::new());
    let mut take = |file: &Entry, content: &mut dyn Read| {
        if file.name == CONTENTS && file.size <= MOST_CONTENTS {
            let mut text = Vec::new();
            content.read_to_end(&mut text)?;
            if hex(&Sha256::digest(&text)) != file.sha256 {
                return Err(Error::Damaged);
            }
            contents = Some(serde_json::from_slice(&text).map_err(|_| nonsense())?);
        } else if file.name == stored(&file.sha256) {
            // What it is for only shows later.
            let new = store.stage(content, "", "")?;
            if new.sha256() != file.sha256 {
                return Err(Error::Damaged);
            }
            staged.insert(file.sha256.clone(), new);
        } else {
            return Err(nonsense());
        }
        Ok(())
    };
    reader.each(&mut take, &|_, _| {}, check)?;
    Ok((contents.ok_or_else(nonsense)?, staged))
}

/// Makes sure that every version can be used, and that nothing else is in there. What the versions
/// say about their shapes is worked out again.
fn look_over(
    store: &Store,
    contents: &mut Contents,
    staged: &Staged,
    check: Check<'_>,
) -> Result<(), Error> {
    let Contents {
        versions, files, ..
    } = contents;
    let mut used = BTreeSet::new();
    let mut shapes: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    for version in &*versions {
        check()?;
        for (file, kind) in files_of(&version.scene) {
            let saved = files.get(&file).ok_or_else(nonsense)?;
            if saved.kind != kind.name() || !staged.contains_key(&saved.sha256) {
                return Err(nonsense());
            }
            used.insert(file);
            if kind == FileKind::Mesh {
                shapes.entry(&saved.sha256).or_default().insert(file);
            }
        }
    }
    let known: BTreeSet<_> = files.values().map(|saved| &saved.sha256).collect();
    if used.len() != files.len() || known.len() != staged.len() {
        return Err(nonsense());
    }

    for (sha256, files) in shapes {
        let bytes = store.read_staged(&staged[sha256])?;
        let mesh = Mesh::from_stl(&bytes, Unit::Millimetre).map_err(|_| nonsense())?;
        let report = mesh.report();
        // Most versions leave most parts where they were.
        let mut places: Vec<(Transform, Bounds)> = Vec::new();
        for version in &mut *versions {
            check()?;
            let objects = version.scene.objects.iter_mut();
            for object in objects.filter(|object| files.contains(&object.mesh)) {
                let place = object.transform;
                let before = places.iter().rev().find(|(known, _)| *known == place);
                let bounds = match before {
                    Some((_, bounds)) => *bounds,
                    None => {
                        let bounds = mesh.placed_bounds(&place).map_err(|_| nonsense())?;
                        places.push((place, bounds));
                        bounds
                    }
                };
                (object.report, object.bounds) = (report, bounds);
            }
        }
    }
    for version in &*versions {
        for object in &version.scene.objects {
            if let Some(texture) = &object.texture {
                let corners = &staged[&files[&texture.corners].sha256];
                if corners.size() != (object.report.triangles * PLACE_BYTES) as u64 {
                    return Err(nonsense());
                }
            }
        }
        let fine = studio_edit::check_limits(&version.scene);
        fine.map_err(|error| refuse(&error.to_string()))?;
    }
    Ok(())
}

fn add(changes: &Changes<'_>, contents: Contents, staged: &Staged) -> Result<ProjectId, Error> {
    let mut numbers = BTreeMap::new();
    for (file, saved) in &contents.files {
        let named = staged[&saved.sha256].named(&saved.name, &saved.kind);
        numbers.insert(*file, changes.add_asset(&named)?.0);
    }
    let mut versions = Vec::new();
    for version in contents.versions {
        let mut operation = version.operation;
        // An import says which file it was.
        if let Some(file) = operation.get_mut("file") {
            let known = file.as_i64().and_then(|file| numbers.get(&file));
            *file = known.map_or(Value::Null, |known| Value::from(*known));
        }
        let scene = version.scene.map_files(|_, file| {
            let known = numbers.get(&file).copied();
            known.ok_or(Error::NotFound("file"))
        })?;
        versions.push(Past {
            scene: serde_json::to_value(scene)?,
            operation,
            created_at: version.created_at,
        });
    }
    let details = Details {
        title: contents.title,
        collection: contents.collection,
        tags: contents.tags,
    };
    changes.bring_project(&details, &versions)
}
