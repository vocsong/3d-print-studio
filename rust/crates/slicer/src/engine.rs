//! The slicer on this computer. Studio only uses the version of Bambu Studio that it was checked
//! with, and compares its files with their recorded fingerprints before each use.

use crate::{
    facts::Facts,
    hash,
    presets::{BadPreset, Presets, Settings, as_file},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read as _},
    path::{Component, Path, PathBuf, Prefix},
};
use studio_worker::Failure;

/// Which slicers were checked, and how. Only a change with new evidence may touch it.
const CATALOG: &str = include_str!("../../../../profiles/slicer-capabilities.json");
/// The way of working that this crate knows.
const RECIPE: &str = "bambu-win-p2s-3mf-v1";
pub const PROGRAM: &str = "bambu-studio.exe";
/// The space a printed part can take up, in millimetres.
pub const ROOM: [f64; 3] = [256.0, 256.0, 256.0];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    schema_version: u32,
    engines: Vec<Record>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    variant: String,
    platform: String,
    verified: bool,
    #[serde(default)]
    recipe: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    executable: PathBuf,
    #[serde(default)]
    fingerprints: BTreeMap<String, String>,
    #[serde(default)]
    preset_fingerprints: BTreeMap<String, String>,
    #[serde(default)]
    profiles: Vec<Entry>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    label: String,
    machine: String,
    material: String,
    bed_type: String,
    nozzle_mm: f64,
    layer_height_mm: f64,
    filament_id: String,
    presets: Names,
    effective_fingerprints: Names,
}

/// Something for each of the three kinds of preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Names {
    pub machine: String,
    pub process: String,
    pub filament: String,
}

/// A slicer that's there and is the one that was checked.
#[derive(Debug, Clone)]
pub struct Engine {
    pub program: PathBuf,
    pub version: String,
    /// Which build this is.
    pub variant: String,
    pub profiles: Vec<Profile>,
}

/// Settings for one printer, material and quality.
#[derive(Debug, Clone)]
pub struct Profile {
    pub id: String,
    pub label: String,
    pub machine: String,
    pub material: String,
    /// The plate it's for.
    pub bed: String,
    pub nozzle: f64,
    pub layer: f64,
    pub presets: Names,
    /// Bambu's number for the material.
    pub filament_id: String,
    /// Changes with every setting.
    pub hash: String,
    /// The files these settings come from, with their fingerprints.
    pub sources: BTreeMap<String, String>,
    pub facts: Facts,
    pub(crate) machine_settings: Settings,
    pub(crate) process_settings: Settings,
    pub(crate) filament_settings: Settings,
}

const NOT_HERE: &str = "Slicing only works on Windows so far. Export a 3MF and slice it in Bambu \
                        Studio.";
const CHANGED: &str = "Bambu Studio's settings for this printer aren't the ones that Studio was \
                       checked with. Installing it again puts them back.";

fn records() -> Result<Vec<Record>, Failure> {
    let catalog: Catalog = serde_json::from_str(CATALOG)?;
    if catalog.schema_version == 1 {
        Ok(catalog.engines)
    } else {
        Err(Failure::refused("Studio's list of slicers is damaged."))
    }
}

/// A path to something on a drive of this computer, with no links on the way.
fn is_plain(path: &Path) -> io::Result<bool> {
    let drive = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) => letter,
            _ => return Ok(false),
        },
        _ => return Ok(false),
    };
    if !is_fixed(drive) {
        return Ok(false);
    }
    // Windows writes the result as \\?\C:\…
    let real = path.canonicalize()?;
    let real = real.to_string_lossy();
    let real = real.strip_prefix(r"\\?\").unwrap_or(&real);
    Ok(real.eq_ignore_ascii_case(&path.to_string_lossy()))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn is_fixed(drive: u8) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    const DRIVE_FIXED: u32 = 3;
    let root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: it's zero-terminated and outlives the call.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
}

#[cfg(not(windows))]
fn is_fixed(_: u8) -> bool {
    false
}

fn file_hash(path: &Path) -> io::Result<String> {
    const MOST: u64 = 256 * 1024 * 1024;
    let mut file = File::open(path)?.take(MOST + 1);
    let (mut hasher, mut total) = (Sha256::new(), 0);
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(crate::hex(&hasher.finalize()));
        }
        total += read as u64;
        if total > MOST {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        hasher.update(&buffer[..read]);
    }
}

impl Engine {
    /// Looks for it where it's usually installed, or in `folder`.
    pub fn find(folder: Option<&Path>) -> Result<Self, Failure> {
        let mut records = records()?.into_iter();
        let here = cfg!(all(windows, target_arch = "x86_64"));
        let record = records.find(|record| {
            let known = record.verified && record.recipe == RECIPE;
            here && known && record.id == "bambu" && record.platform == "win32"
        });
        let record = record.ok_or_else(|| Failure::refused(NOT_HERE))?;
        let program = folder.map_or(record.executable.clone(), |folder| folder.join(PROGRAM));
        let folder = program.parent().unwrap_or(Path::new("")).to_owned();
        let version = readable(&record.version);
        let missing = || {
            Failure::refused(format!(
                "Slicing needs Bambu Studio {version}, which isn't in {}. It's free from \
                 bambulab.com.",
                folder.display()
            ))
        };
        let other = || {
            Failure::refused(format!(
                "There's a Bambu Studio in {}, but it isn't {version}, the version that Studio was \
                 checked with. Export a 3MF and slice it there instead.",
                folder.display()
            ))
        };
        let look = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => missing(),
            _ => other(),
        };
        if !is_plain(&program).map_err(look)? {
            return Err(other());
        }
        for (name, expected) in &record.fingerprints {
            if file_hash(&folder.join(name)).map_err(look)? != *expected {
                return Err(other());
            }
        }
        let presets = folder.join("resources").join("profiles").join("BBL");
        let mut presets = Presets::new(&presets, &record.preset_fingerprints);
        let profiles = record.profiles.iter();
        let profiles: Result<_, _> = profiles
            .map(|entry| Profile::new(entry, &mut presets))
            .collect();
        Ok(Self {
            program,
            version: record.version.clone(),
            variant: record.variant.clone(),
            profiles: profiles?,
        })
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }
}

/// `02.09.01.70` as people write it: `2.9.1`.
pub fn readable(version: &str) -> String {
    let parts = version.split('.').take(3);
    let parts: Vec<_> = parts
        .map(|part| part.trim_start_matches('0'))
        .map(|part| if part.is_empty() { "0" } else { part })
        .collect();
    parts.join(".")
}

impl Profile {
    fn new(entry: &Entry, presets: &mut Presets<'_>) -> Result<Self, Failure> {
        let mut resolve = |kind: &str, name: &str| {
            presets.resolve(kind, name).map_err(|bad| match bad {
                BadPreset::Io(error) => Failure::Io(error),
                BadPreset::Missing(file) | BadPreset::Changed(file) | BadPreset::Unusable(file) => {
                    Failure::refused(format!("{CHANGED} ({file})"))
                }
            })
        };
        let machine = resolve("machine", &entry.presets.machine)?;
        let mut process = resolve("process", &entry.presets.process)?;
        let filament = resolve("filament", &entry.presets.filament)?;
        let plate = entry.bed_type.as_str().into();
        process.settings.insert("curr_bed_type".to_owned(), plate);

        let is = |settings: &Settings, key: &str, value: Value| settings.get(key) == Some(&value);
        let printers = json!([entry.presets.machine]);
        // The rest of Studio relies on these: the size of the bed, one nozzle, and so on.
        let expected = is(&machine.settings, "printer_model", json!(entry.machine))
            && is(&machine.settings, "nozzle_diameter", json!(["0.4"]))
            && is(
                &machine.settings,
                "printable_area",
                json!(["0x0", "256x0", "256x256", "0x256"]),
            )
            && is(&machine.settings, "bed_exclude_area", json!([]))
            && is(&machine.settings, "printable_height", json!("256"))
            && is(&process.settings, "compatible_printers", printers.clone())
            && is(&filament.settings, "compatible_printers", printers)
            && is(&filament.settings, "filament_type", json!([entry.material]))
            && is(&filament.settings, "filament_id", json!(entry.filament_id));
        let hashes = Names {
            machine: hash(&as_file(&machine.settings)),
            process: hash(&as_file(&process.settings)),
            filament: hash(&as_file(&filament.settings)),
        };
        if !expected || hashes != entry.effective_fingerprints {
            return Err(Failure::refused(CHANGED));
        }
        let sources = [&machine, &process, &filament].into_iter();
        let sources = sources.flat_map(|resolved| resolved.sources.clone());
        // In alphabetical order, as Python has them.
        let all = json!({
            "filament": hashes.filament, "machine": hashes.machine, "process": hashes.process,
        });
        let entry = entry.clone();
        Ok(Self {
            facts: Facts::new(&process.settings, &filament.settings, &entry.bed_type),
            hash: hash(&as_file(&all)),
            sources: sources.collect(),
            id: entry.id,
            label: entry.label,
            machine: entry.machine,
            material: entry.material,
            bed: entry.bed_type,
            nozzle: entry.nozzle_mm,
            layer: entry.layer_height_mm,
            presets: entry.presets,
            filament_id: entry.filament_id,
            machine_settings: machine.settings,
            process_settings: process.settings,
            filament_settings: filament.settings,
        })
    }
}

/// A slicer that isn't there, with made-up settings, for tests of the screens.
#[cfg(feature = "made-up")]
pub fn made_up_engine() -> Engine {
    Engine {
        program: PathBuf::from("nowhere").join(PROGRAM),
        version: "02.09.01.70".to_owned(),
        variant: "made-up".to_owned(),
        profiles: ["PLA", "PETG"].map(made_up).into(),
    }
}

/// A profile with made-up settings.
#[cfg(any(test, feature = "made-up"))]
pub(crate) fn made_up(material: &str) -> Profile {
    let text = |keys: &str, value: &str| -> Settings {
        let keys = keys.split_whitespace();
        keys.map(|key| (key.to_owned(), format!("{value} {key}").into()))
            .collect()
    };
    let machine = text(
        "machine_start_gcode machine_end_gcode layer_change_gcode change_filament_gcode \
         retraction_length",
        "machine",
    );
    let mut process = text(
        "initial_layer_print_height wall_loops sparse_infill_density spiral_mode brim_width \
         default_acceleration inner_wall_speed internal_solid_infill_speed \
         outer_wall_acceleration outer_wall_speed overhang_1_4_speed overhang_2_4_speed \
         overhang_3_4_speed prime_tower_brim_width prime_tower_width sparse_infill_pattern \
         sparse_infill_speed top_surface_speed",
        "process",
    );
    process.insert("enable_support".to_owned(), "0".into());
    let filament = text(
        "filament_flow_ratio nozzle_temperature nozzle_temperature_initial_layer \
         textured_plate_temp textured_plate_temp_initial_layer filament_max_volumetric_speed \
         filament_density",
        "filament",
    );
    Profile {
        id: format!("made-up-{}", material.to_lowercase()),
        label: format!("Made up / {material}"),
        machine: "Printer".to_owned(),
        material: material.to_owned(),
        bed: "Textured PEI Plate".to_owned(),
        nozzle: 0.4,
        layer: 0.2,
        presets: Names {
            machine: "Printer 0.4".to_owned(),
            process: "Standard".to_owned(),
            filament: format!("{material} Basic"),
        },
        filament_id: "GFX00".to_owned(),
        hash: hash(material.as_bytes()),
        sources: BTreeMap::new(),
        facts: Facts::default(),
        machine_settings: machine,
        process_settings: process,
        filament_settings: filament,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_written_the_way_people_do() {
        assert_eq!(readable("02.09.01.70"), "2.9.1");
        assert_eq!(readable("10.00.02"), "10.0.2");
    }

    #[test]
    fn only_one_slicer_was_checked() {
        let records = records().unwrap();
        let known = records.iter().filter(|record| record.verified);
        let known: Vec<_> = known.map(|record| &record.variant[..]).collect();
        assert_eq!(known, ["bambu-win-x64-02.09.01.70"]);
        assert!(records.len() > 1);
    }

    #[cfg(windows)]
    #[test]
    fn a_program_that_only_has_the_right_name_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let reason = |folder: &Path| match Engine::find(Some(folder)) {
            Err(Failure::Refused(reason)) => reason,
            other => panic!("{other:?}"),
        };
        // Temporary folders can be behind a link or a short name.
        let place = folder.path().canonicalize().unwrap();
        let place = PathBuf::from(place.to_string_lossy().trim_start_matches(r"\\?\"));
        assert!(reason(&place).starts_with("Slicing needs Bambu Studio 2.9.1, which isn't in"));
        std::fs::write(place.join(PROGRAM), "not a slicer").unwrap();
        std::fs::write(place.join("BambuStudio.dll"), "not a library").unwrap();
        assert!(reason(&place).contains("but it isn't 2.9.1"));
        for elsewhere in [r"\\server\share", "relative", r"\\?\C:\Program Files"] {
            let reason = reason(Path::new(elsewhere));
            assert!(
                !reason.is_empty() && !reason.contains("damaged"),
                "{reason}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_say_that_it_does_not_work_there_yet() {
        assert!(matches!(Engine::find(None), Err(Failure::Refused(reason)) if reason == NOT_HERE));
    }
}
