//! Puts Bambu Studio's own presets together the way it does itself. Each one can build on a parent
//! and take in others. Only files whose fingerprints were checked before are used.

use crate::hash;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::Path,
};

/// No preset is nearly this large.
const MAX_BYTES: u64 = 512 * 1024;
/// How many build on each other.
const DEEPEST: usize = 24;
/// About the preset itself. A preset that builds on it doesn't take these over.
const OWN: [&str; 10] = [
    "name",
    "inherits",
    "include",
    "type",
    "from",
    "setting_id",
    "instantiation",
    "description",
    "version",
    "filament_id",
];

pub type Settings = BTreeMap<String, Value>;

#[derive(Debug)]
pub enum BadPreset {
    Missing(String),
    /// It isn't the file that was checked.
    Changed(String),
    /// It can't be understood, or it builds on itself.
    Unusable(String),
    Io(io::Error),
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub settings: Settings,
    /// Every file it was made from, with its fingerprint.
    pub sources: BTreeMap<String, String>,
}

pub struct Presets<'a> {
    folder: &'a Path,
    /// The fingerprint of each file that may be used, by its path below the folder.
    approved: &'a BTreeMap<String, String>,
    known: HashMap<(String, String), Resolved>,
}

impl<'a> Presets<'a> {
    pub fn new(folder: &'a Path, approved: &'a BTreeMap<String, String>) -> Self {
        Self {
            folder,
            approved,
            known: HashMap::new(),
        }
    }

    /// `kind` is `machine`, `process` or `filament`.
    pub fn resolve(&mut self, kind: &str, name: &str) -> Result<Resolved, BadPreset> {
        self.follow(kind, name, 0)
    }

    fn follow(&mut self, kind: &str, name: &str, depth: usize) -> Result<Resolved, BadPreset> {
        let key = (kind.to_owned(), name.to_owned());
        if let Some(known) = self.known.get(&key) {
            return Ok(known.clone());
        }
        let file = format!("{kind}/{name}.json");
        let bad = || BadPreset::Unusable(file.clone());
        // This also means that a name can't lead out of the folder.
        let Some(expected) = self.approved.get(&file) else {
            return Err(BadPreset::Changed(file));
        };
        if depth > DEEPEST {
            return Err(bad());
        }
        let path = self.folder.join(kind).join(format!("{name}.json"));
        let bytes = match fs::metadata(&path) {
            Ok(facts) if facts.len() > MAX_BYTES => return Err(BadPreset::Changed(file)),
            Ok(_) => fs::read(&path).map_err(BadPreset::Io)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(BadPreset::Missing(file));
            }
            Err(error) => return Err(BadPreset::Io(error)),
        };
        let fingerprint = hash(&bytes);
        if fingerprint != *expected {
            return Err(BadPreset::Changed(file));
        }
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let own: Map<String, Value> = serde_json::from_slice(bytes).map_err(|_| bad())?;
        let text = |key: &str| own.get(key).and_then(Value::as_str);
        if text("name") != Some(name) || text("type").is_some_and(|found| found != kind) {
            return Err(bad());
        }
        let plain = |value: &Value| {
            let list = |list: &Vec<Value>| list.iter().all(Value::is_string);
            value.is_string() || value.as_array().is_some_and(list)
        };
        let settings = own.iter().filter(|(key, _)| !OWN.contains(&key.as_str()));
        if !settings.map(|(_, value)| value).all(plain) {
            return Err(bad());
        }

        let parent = text("inherits").filter(|parent| !parent.is_empty());
        let include = own
            .get("include")
            .map_or(Some(&[][..]), |list| list.as_array().map(|list| &list[..]));
        let include = include.ok_or_else(bad)?.iter().map(Value::as_str);
        let include: Option<Vec<_>> = include.collect();
        let (mut settings, mut sources) = (Settings::new(), BTreeMap::new());
        // Later ones win: first the parent, then what it takes in, then its own.
        for name in parent.into_iter().chain(include.ok_or_else(bad)?) {
            let part = self.follow(kind, name, depth + 1)?;
            let keeps = |key: &str| {
                // A filament goes by the number of the one it's based on.
                let number = kind == "filament" && Some(name) == parent && key == "filament_id";
                !OWN.contains(&key) || number
            };
            let taken = part.settings.into_iter().filter(|(key, _)| keeps(key));
            settings.extend(taken);
            sources.extend(part.sources);
        }
        let own = own.into_iter();
        settings.extend(own.filter(|(key, _)| !matches!(key.as_str(), "inherits" | "include")));
        settings.insert("type".to_owned(), kind.into());
        sources.insert(file, fingerprint);
        let resolved = Resolved { settings, sources };
        self.known.insert(key, resolved.clone());
        Ok(resolved)
    }
}

/// The same bytes that the Python version writes, because fingerprints of these were approved.
pub fn as_file(settings: &impl serde::Serialize) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(settings).expect("text is always valid JSON");
    bytes.push(b'\n');
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(resolved: &Resolved) -> Value {
        serde_json::to_value(&resolved.settings).unwrap()
    }

    /// The same presets as in the Python version's test.
    #[test]
    fn a_preset_takes_its_parent_then_its_parts_then_its_own() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("process")).unwrap();
        let mut approved = BTreeMap::new();
        let mut write = |name: &str, mut preset: Value| {
            preset["name"] = name.into();
            let bytes = serde_json::to_vec(&preset).unwrap();
            let file = format!("process/{name}.json");
            approved.insert(file.clone(), hash(&bytes));
            fs::write(folder.path().join(file), bytes).unwrap();
        };
        write(
            "base",
            json!({ "wall_loops": "2", "sparse_infill_density": "15%", "layer_height": "0.2",
                    "setting_id": "not-leaf" }),
        );
        let template = json!({ "wall_loops": "4", "sparse_infill_density": "20%" });
        write("template", template);
        write(
            "leaf",
            json!({ "inherits": "base", "include": ["template"], "wall_loops": "3",
                    "setting_id": "leaf-id" }),
        );
        write("round", json!({ "inherits": "trip" }));
        write("trip", json!({ "include": ["round"] }));
        write("orphan", json!({ "inherits": "nobody" }));
        write("odd", json!({ "wall_loops": 3 }));

        let mut presets = Presets::new(folder.path(), &approved);
        let leaf = presets.resolve("process", "leaf").unwrap();
        assert_eq!(
            settings(&leaf),
            json!({ "name": "leaf", "type": "process", "wall_loops": "3",
                    "sparse_infill_density": "20%", "layer_height": "0.2",
                    "setting_id": "leaf-id" })
        );
        assert_eq!(leaf.sources.len(), 3);
        for name in ["round", "odd"] {
            let bad = presets.resolve("process", name);
            assert!(matches!(bad, Err(BadPreset::Unusable(_))), "{name}");
        }
        for name in ["orphan", "../process/leaf", "nobody"] {
            let bad = presets.resolve("process", name);
            assert!(matches!(bad, Err(BadPreset::Changed(_))), "{name}");
        }

        // A file that isn't what it was isn't used, not even deep down.
        let base = folder.path().join("process/base.json");
        fs::write(&base, "{\"name\": \"base\"}").unwrap();
        let mut presets = Presets::new(folder.path(), &approved);
        let changed = presets.resolve("process", "leaf");
        assert!(matches!(changed, Err(BadPreset::Changed(file)) if file == "process/base.json"));
        fs::remove_file(base).unwrap();
        let mut presets = Presets::new(folder.path(), &approved);
        let missing = presets.resolve("process", "leaf");
        assert!(matches!(missing, Err(BadPreset::Missing(_))));
    }

    #[test]
    fn a_filament_keeps_the_number_of_the_one_it_is_based_on() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("filament")).unwrap();
        let mut approved = BTreeMap::new();
        for (name, preset) in [
            (
                "base",
                json!({ "name": "base", "filament_id": "GFA00", "from": "system" }),
            ),
            (
                "part",
                json!({ "name": "part", "filament_id": "other", "speed": ["1", "2"] }),
            ),
            (
                "leaf",
                json!({ "name": "leaf", "inherits": "base", "include": ["part"] }),
            ),
        ] {
            let file = format!("filament/{name}.json");
            let bytes = serde_json::to_vec(&preset).unwrap();
            approved.insert(file.clone(), hash(&bytes));
            fs::write(folder.path().join(file), bytes).unwrap();
        }
        let mut presets = Presets::new(folder.path(), &approved);
        let leaf = presets.resolve("filament", "leaf").unwrap();
        assert_eq!(
            settings(&leaf),
            json!({ "name": "leaf", "type": "filament", "filament_id": "GFA00",
                    "speed": ["1", "2"] })
        );
    }

    #[test]
    fn files_are_written_the_way_python_writes_them() {
        let odd = json!({ "b": "é \"\u{1}\u{7f}\n\\/", "a": ["1", "2"] });
        let expected = "{\"a\":[\"1\",\"2\"],\"b\":\"é \\\"\\u0001\u{7f}\\n\\\\/\"}\n";
        let settings: Settings = serde_json::from_value(odd).unwrap();
        assert_eq!(as_file(&settings), expected.as_bytes());
    }
}
