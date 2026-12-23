//! Reads what a P2S tells about itself. Reports can be partial, and each one stands for itself: what
//! isn't in it is unknown, even if an earlier one had it.

use crate::link::{Doing, Job, Look, Place, Tray};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Number, Value};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, fmt};

const MOST: usize = 128 * 1024;
pub const MODEL: &str = "P2S";

/// JSON in which nothing is there twice. Otherwise it wouldn't be clear which one counts.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Strict;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON")
            }

            fn visit_unit<E>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Strict, E> {
                Ok(Strict(
                    Number::from_f64(value).map_or(Value::Null, Value::Number),
                ))
            }

            fn visit_str<E>(self, value: &str) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Strict, A::Error> {
                let mut all = Vec::new();
                while let Some(Strict(item)) = items.next_element()? {
                    all.push(item);
                }
                Ok(Strict(Value::Array(all)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Strict, A::Error> {
                let mut all = Map::new();
                while let Some((name, Strict(value))) = fields.next_entry::<String, Strict>()? {
                    if all.insert(name, value).is_some() {
                        return Err(A::Error::custom("something is there twice"));
                    }
                }
                Ok(Strict(Value::Object(all)))
            }
        }
        deserializer.deserialize_any(Read)
    }
}

/// The printer's names for what it's doing.
fn doing(name: &str) -> Option<Doing> {
    Some(match name {
        "IDLE" => Doing::Idle,
        "PREPARE" | "SLICING" => Doing::Preparing,
        "RUNNING" => Doing::Printing,
        "PAUSE" => Doing::Paused,
        "FINISH" => Doing::Finished,
        "FAILED" => Doing::Failed,
        _ => return None,
    })
}

/// A number that's only a name. The printer writes some of them as text.
fn name(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::Number(number) => number.as_u64()?.to_string(),
        Value::String(text) => text.clone(),
        _ => return None,
    };
    let digits = (1..=10).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    digits.then_some(text)
}

fn number(value: Option<&Value>, least: f64, most: f64) -> Option<f64> {
    value?
        .as_f64()
        .filter(|number| (least..=most).contains(number))
}

fn trays(ams: Option<&Value>) -> Vec<Tray> {
    let units = ams.and_then(|ams| ams.get("ams")?.as_array());
    let mut found = BTreeMap::new();
    for unit in units.into_iter().flatten().take(16) {
        let slots = unit.get("tray").and_then(Value::as_array);
        let (Some(unit), Some(slots)) = (name(unit.get("id")), slots) else {
            continue;
        };
        for tray in slots.iter().take(16) {
            let Some(slot) = name(tray.get("id")) else {
                continue;
            };
            let place = Place {
                unit: unit.clone(),
                slot,
            };
            let text = |key: &str| tray.get(key)?.as_str();
            let material = text("tray_type").filter(|text| {
                let plain = |b: u8| b.is_ascii_alphanumeric() || b" _+-".contains(&b);
                (1..=20).contains(&text.len()) && text.bytes().all(plain)
            });
            let colour = text("tray_color").filter(|text| {
                matches!(text.len(), 6 | 8) && text.bytes().all(|b| b.is_ascii_hexdigit())
            });
            let part = |text: &str, at: usize| u8::from_str_radix(&text[at..at + 2], 16).ok();
            let colour = colour.and_then(|c| Some([part(c, 0)?, part(c, 2)?, part(c, 4)?]));
            let tray = Tray {
                place: place.clone(),
                material: material.map(str::to_uppercase),
                colour,
                // Its number for the spool isn't checked with a real printer yet.
                spool: None,
            };
            found.insert(place, tray);
        }
    }
    found.into_values().collect()
}

/// The version of the printer itself, from a list of the versions of its parts.
fn firmware(info: Option<&Value>) -> Option<String> {
    let info = info?;
    if info.get("command")?.as_str()? != "get_version" {
        return None;
    }
    let parts = info.get("module")?.as_array()?.iter().take(32);
    let mut own = parts.filter(|part| part.get("name").and_then(Value::as_str) == Some("ota"));
    let version = own.next()?.get("sw_ver")?.as_str()?;
    let numbers: Vec<_> = version.split('.').collect();
    let plain =
        |part: &&str| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    let good = (3..=5).contains(&numbers.len()) && numbers.iter().all(plain);
    (good && own.next().is_none()).then(|| version.to_owned())
}

/// What a report says. `known` is the firmware, which comes in reports of its own.
pub fn read(bytes: &[u8], serial: &str, at: f64, known: &mut Option<String>) -> Option<Look> {
    if bytes.len() > MOST {
        return None;
    }
    let Strict(report) = serde_json::from_slice(bytes).ok()?;
    if let Some(version) = firmware(report.get("info")) {
        *known = Some(version);
    }
    let print = report.get("print")?;
    if print.get("command")?.as_str()? != "push_status" {
        return None;
    }
    let doing = print
        .get("gcode_state")
        .and_then(Value::as_str)
        .and_then(doing);
    let task = name(print.get("subtask_id"));
    let job = task.filter(|_| doing.is_some_and(|doing| doing != Doing::Idle));
    let minutes = print.get("mc_remaining_time").and_then(Value::as_u64);
    Some(Look {
        at,
        serial: serial.to_owned(),
        model: MODEL.to_owned(),
        firmware: known.clone(),
        doing,
        job: job.map(|task| {
            // Whether this number is really different for each print isn't known, so it's a hint.
            let id = Sha256::digest(format!("{serial}:{task}"));
            Job {
                id: id
                    .iter()
                    .take(12)
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
                sure: false,
                mark: None,
            }
        }),
        trays: trays(print.get("ams")),
        // A report can leave some out, and doesn't say so.
        all_trays: false,
        nozzle: None,
        plate: None,
        free: None,
        takes_files: false,
        takes_orders: false,
        camera: false,
        percent: number(print.get("mc_percent"), 0.0, 100.0),
        minutes_left: minutes
            .filter(|m| *m <= 10_080)
            .map(|minutes| minutes as u32),
        bed_heat: number(print.get("bed_temper"), -40.0, 200.0),
        nozzle_heat: number(print.get("nozzle_temper"), -40.0, 400.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn look(report: &Value) -> Option<Look> {
        read(report.to_string().as_bytes(), "S1", 5.0, &mut None)
    }

    #[test]
    fn a_report_says_what_the_printer_is_doing() {
        let mut version = None;
        let info = json!({ "info": { "command": "get_version", "module": [
            { "name": "ams", "sw_ver": "9.9.9.9" }, { "name": "ota", "sw_ver": "01.02.03.04" } ] } });
        // It's about the firmware only, so nobody knows what the printer is doing.
        assert_eq!(
            read(info.to_string().as_bytes(), "S1", 5.0, &mut version),
            None
        );
        assert_eq!(version.as_deref(), Some("01.02.03.04"));
        let report = json!({ "print": { "command": "push_status", "gcode_state": "RUNNING",
            "subtask_id": "77", "mc_percent": 41, "mc_remaining_time": 12, "bed_temper": 64.5,
            "nozzle_temper": 219, "something": "new", "ams": { "ams": [{ "id": "0", "tray": [
                { "id": "0", "tray_type": "pla", "tray_color": "FF8000FF" },
                { "id": 1, "tray_type": "<odd>", "tray_color": "red" },
                { "id": "x", "tray_type": "PLA" } ] }] } } });
        let look = read(report.to_string().as_bytes(), "S1", 5.0, &mut version).unwrap();
        assert_eq!(
            (look.doing, look.percent, look.minutes_left),
            (Some(Doing::Printing), Some(41.0), Some(12))
        );
        assert_eq!((look.bed_heat, look.nozzle_heat), (Some(64.5), Some(219.0)));
        assert_eq!(
            (look.firmware.as_deref(), &look.serial[..]),
            (Some("01.02.03.04"), "S1")
        );
        let job = look.job.unwrap();
        // The printer's own number isn't kept anywhere.
        assert!(!job.sure && job.id.len() == 24 && !job.id.contains("77"));
        assert_eq!(look.trays.len(), 2);
        assert_eq!(look.trays[0].material.as_deref(), Some("PLA"));
        assert_eq!(look.trays[0].colour, Some([255, 128, 0]));
        assert_eq!(
            (&look.trays[1].material, look.trays[1].colour),
            (&None, None)
        );
        assert!(!look.all_trays && !look.takes_files && !look.takes_orders);
    }

    #[test]
    fn nothing_is_taken_over_from_earlier_or_guessed() {
        let part = json!({ "print": { "command": "push_status", "mc_percent": 42 } });
        let look = look(&part).unwrap();
        assert_eq!(
            (look.doing, look.job, look.percent),
            (None, None, Some(42.0))
        );
        assert_eq!((look.bed_heat, look.trays.len()), (None, 0));
        for (state, expected) in [
            (json!("IDLE"), Some(Doing::Idle)),
            (json!("FINISH"), Some(Doing::Finished)),
            (json!("DANCING"), None),
            (json!(7), None),
        ] {
            let report = json!({ "print": { "command": "push_status", "gcode_state": state } });
            assert_eq!(self::look(&report).unwrap().doing, expected);
        }
    }

    #[test]
    fn reports_that_make_no_sense_are_left_out() {
        for bytes in [
            &b"nonsense"[..],
            b"[]",
            b"{}",
            br#"{"print": {"command": "pushing"}}"#,
            br#"{"print": {"command": "push_status", "gcode_state": "IDLE", "gcode_state": "RUNNING"}}"#,
            b"\xff\xfe",
        ] {
            assert_eq!(read(bytes, "S1", 5.0, &mut None), None);
        }
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert_eq!(read(deep.as_bytes(), "S1", 5.0, &mut None), None);
        let long = json!({ "print": { "command": "push_status", "note": "x".repeat(200_000) } });
        assert_eq!(look(&long), None);
        // Numbers that can't be right are unknown.
        let odd = json!({ "print": { "command": "push_status", "mc_percent": 400,
            "bed_temper": "hot", "mc_remaining_time": -5 } });
        let odd = look(&odd).unwrap();
        assert_eq!(
            (odd.percent, odd.bed_heat, odd.minutes_left),
            (None, None, None)
        );
    }
}
