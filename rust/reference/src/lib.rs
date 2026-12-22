//! What the Python version made of each test model, and a way to compare against it.
//!
//! `record.py` writes the answers. Tests of the Rust importers load them from here.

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

/// The top folder of the repository.
pub fn repository() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// Every recorded model, in name order.
pub fn cases() -> io::Result<Vec<Case>> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("expected");
    let mut cases = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        // Finder, for one, leaves its own files in folders.
        if path.extension().is_none_or(|kind| kind != "json") {
            continue;
        }
        let bad = |what: &str| io::Error::other(format!("{}: {what}", path.display()));
        let mut record: Map<String, Value> = serde_json::from_slice(&fs::read(&path)?)?;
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
