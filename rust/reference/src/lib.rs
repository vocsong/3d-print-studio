//! What the Python version made of each test model and edit, and a way to compare against it.
//!
//! The Python version is gone since Studio replaced it, so these answers never change any more. Tests
//! of the importers and edits load them from here.

use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct Case {
    /// The model's file name, such as `cube.glb`.
    pub name: String,
    pub path: PathBuf,
    /// The unit the user picked. Only STL files need it.
    pub units: String,
    pub sha256: String,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Scene(Value),
    /// Python's reason. Rust must refuse the file too, but may word it differently.
    Refused(String),
}

/// A change made to one of the test models.
#[derive(Debug, Clone)]
pub struct Edit {
    pub name: String,
    /// The name of the [`Case`] it starts from.
    pub model: String,
    /// The objects it was given, by position.
    pub objects: Vec<usize>,
    pub operation: String,
    pub parameters: Value,
    /// Everything else that was recorded: either `refused`, or `made` with the new objects.
    pub answer: Value,
}

/// A project changed step by step.
#[derive(Debug, Clone)]
pub struct Chain {
    pub name: String,
    /// The name of the [`Case`] it starts from, or `None` for an empty project.
    pub model: Option<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone)]
pub struct Step {
    pub operation: String,
    pub parameters: Value,
    /// The objects it was given, by position, in order.
    pub objects: Vec<usize>,
    /// The triangles it was given, for operations that take some.
    pub faces: Vec<u32>,
    pub answer: Answer,
}

/// What Python's review of a plate says about a model, with everything in it on that plate.
#[derive(Debug, Clone)]
pub struct Check {
    /// The name of the [`Case`].
    pub model: String,
    pub review: Value,
}

/// Exact numbers about the solid in a STEP file.
#[derive(Debug, Clone)]
pub struct Measured {
    /// The name of the [`Case`].
    pub model: String,
    /// For each place it was put: its size there, and each of its flat sides.
    pub places: Vec<Value>,
}

/// The top folder of the repository.
pub fn repository() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// The recorded files in this folder.
fn records(folder: &str) -> io::Result<Vec<(PathBuf, Map<String, Value>)>> {
    let mut records = Vec::new();
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(folder))? {
        let path = entry?.path();
        // Finder, for one, leaves its own files in folders.
        if path.extension().is_some_and(|kind| kind == "json") {
            let record = serde_json::from_slice(&fs::read(&path)?)?;
            records.push((path, record));
        }
    }
    records.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(records)
}

/// Every recorded edit, in name order.
pub fn edits() -> io::Result<Vec<Edit>> {
    let read = |(path, mut record): (PathBuf, Map<String, Value>)| {
        let bad = || io::Error::other(format!("{}: isn't a recorded edit", path.display()));
        let mut take = |key: &str| record.remove(key).ok_or_else(bad);
        let text = |value: Value| value.as_str().map(str::to_owned).ok_or_else(bad);
        let edit = Edit {
            name: path.file_stem().unwrap_or_default().display().to_string(),
            model: text(take("model")?)?,
            objects: serde_json::from_value(take("objects")?)?,
            operation: text(take("operation")?)?,
            parameters: take("parameters")?,
            answer: record.into(),
        };
        if edit.answer["made"].is_array() == edit.answer["refused"].is_string() {
            return Err(bad());
        }
        Ok(edit)
    };
    records("expected/edits")?.into_iter().map(read).collect()
}

/// Every recorded chain of edits, in name order.
pub fn chains() -> io::Result<Vec<Chain>> {
    let mut chains = Vec::new();
    for (path, mut record) in records("expected/chains")? {
        let bad = || io::Error::other(format!("{}: isn't a recorded chain", path.display()));
        let mut steps = Vec::new();
        let recorded = record.remove("steps").ok_or_else(bad)?;
        for mut step in serde_json::from_value::<Vec<Map<String, Value>>>(recorded)? {
            let answer = match (step.remove("scene"), step.remove("refused")) {
                (Some(scene), None) => Answer::Scene(scene),
                (None, Some(Value::String(reason))) => Answer::Refused(reason),
                _ => return Err(bad()),
            };
            let faces = step
                .remove("faces")
                .unwrap_or_else(|| Value::Array(Vec::new()));
            let mut take = |key: &str| step.remove(key).ok_or_else(bad);
            steps.push(Step {
                operation: serde_json::from_value(take("operation")?)?,
                parameters: take("parameters")?,
                objects: serde_json::from_value(take("objects")?)?,
                faces: serde_json::from_value(faces)?,
                answer,
            });
        }
        chains.push(Chain {
            name: path.file_stem().unwrap_or_default().display().to_string(),
            model: serde_json::from_value(record.remove("model").ok_or_else(bad)?)?,
            steps,
        });
    }
    Ok(chains)
}

/// Every recorded plate review, in name order.
pub fn checks() -> io::Result<Vec<Check>> {
    let read = |(path, mut review): (PathBuf, Map<String, Value>)| {
        let bad = || io::Error::other(format!("{}: isn't a recorded review", path.display()));
        let model = review.remove("model").ok_or_else(bad)?;
        Ok(Check {
            model: model.as_str().ok_or_else(bad)?.to_owned(),
            review: review.into(),
        })
    };
    records("expected/checks")?.into_iter().map(read).collect()
}

/// Every measured solid, in name order.
pub fn measures() -> io::Result<Vec<Measured>> {
    let read = |(path, mut record): (PathBuf, Map<String, Value>)| {
        let bad = || io::Error::other(format!("{}: isn't a measured solid", path.display()));
        let mut take = |key: &str| record.remove(key).ok_or_else(bad);
        Ok(Measured {
            model: serde_json::from_value(take("model")?)?,
            places: serde_json::from_value(take("places")?)?,
        })
    };
    let records = records("expected/measures")?.into_iter();
    records.map(read).collect()
}

/// What the Python version makes of links to models.
#[derive(Debug, Clone)]
pub struct Links {
    /// Each with the page it leads to, or `null`.
    pub links: Vec<(String, Value)>,
    /// Texts, and what's left of each as a title and as evidence for a licence.
    pub texts: Vec<(String, [Option<String>; 2])>,
}

pub fn links() -> io::Result<Links> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("expected/web");
    let read = |name: &str| -> io::Result<Value> {
        Ok(serde_json::from_slice(&fs::read(folder.join(name))?)?)
    };
    let (mut links, mut texts) = (Vec::new(), Vec::new());
    let rows = |value: &Value| value.as_array().cloned().unwrap_or_default();
    for row in rows(&read("links.json")?["links"]) {
        links.push((
            serde_json::from_value(row["link"].clone())?,
            row["page"].clone(),
        ));
    }
    for row in rows(&read("texts.json")?["texts"]) {
        let text = |key: &str| serde_json::from_value(row[key].clone());
        let left = [text("title")?, text("licenseEvidence")?];
        texts.push((serde_json::from_value(row["text"].clone())?, left));
    }
    Ok(Links { links, texts })
}

/// Every recorded model, in name order.
pub fn cases() -> io::Result<Vec<Case>> {
    let mut cases = Vec::new();
    for (path, mut record) in records("expected")? {
        let bad = |what: &str| io::Error::other(format!("{}: {what}", path.display()));
        let mut text = |key: &str| match record.remove(key) {
            Some(Value::String(text)) => Ok(text),
            _ => Err(bad(&format!("no {key}"))),
        };
        let (input, units, sha256) = (text("input")?, text("units")?, text("sha256")?);
        let answer = match (record.remove("scene"), record.remove("refused")) {
            (Some(scene), None) => Answer::Scene(scene),
            (None, Some(Value::String(reason))) => Answer::Refused(reason),
            _ => return Err(bad("needs either a scene or a refusal")),
        };
        let name = input.rsplit('/').next().unwrap_or(&input).to_owned();
        cases.push(Case {
            name,
            path: repository().join(&input),
            units,
            sha256,
            answer,
        });
    }
    cases.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(cases)
}

/// Lists every difference, with where it is. Empty means they match.
///
/// Text, structure and anything recorded as a whole number, such as a count, must be equal.
/// Numbers recorded with a decimal point may differ by `tolerance`, or by that fraction of the
/// expected value if it's larger than 1.
pub fn differences(expected: &Value, actual: &Value, tolerance: f64) -> Vec<String> {
    let mut found = Vec::new();
    compare("", expected, actual, tolerance, &mut found);
    found
}

fn compare(at: &str, expected: &Value, actual: &Value, tolerance: f64, found: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Object(expected), Value::Object(actual)) => {
            for (key, value) in expected {
                match actual.get(key) {
                    Some(other) => compare(&format!("{at}.{key}"), value, other, tolerance, found),
                    None => found.push(format!("{at}.{key}: missing, expected {value}")),
                }
            }
            for (key, value) in actual {
                if !expected.contains_key(key) {
                    found.push(format!("{at}.{key}: unexpected {value}"));
                }
            }
        }
        (Value::Array(expected), Value::Array(actual)) => {
            if expected.len() != actual.len() {
                let (want, got) = (expected.len(), actual.len());
                found.push(format!("{at}: expected {want} items, got {got}"));
            }
            for (index, (value, other)) in expected.iter().zip(actual).enumerate() {
                compare(&format!("{at}[{index}]"), value, other, tolerance, found);
            }
        }
        _ if expected == actual || close(expected, actual, tolerance) => {}
        _ => found.push(format!("{at}: expected {expected}, got {actual}")),
    }
}

fn close(expected: &Value, actual: &Value, tolerance: f64) -> bool {
    // Two different whole numbers are never close. Very large ones could look equal as floats.
    if !expected.is_f64() && !actual.is_f64() {
        return false;
    }
    let (Some(want), Some(got)) = (expected.as_f64(), actual.as_f64()) else {
        return false;
    };
    let allowed = if expected.is_f64() {
        tolerance * want.abs().max(1.0)
    } else {
        0.0
    };
    (want - got).abs() <= allowed
}
