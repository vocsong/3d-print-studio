//! Starts Bambu Studio on one plate, and judges from what it says whether that really worked.

use crate::{
    archive::PlateReport,
    engine::{Engine, Profile},
    input::MAX_TRIANGLES,
    presets::as_file,
    sandbox::{self, Ended, Limits, Trouble},
};
use serde::Deserialize;
use std::{fs, io, path::Path};
use studio_worker::Failure;

const INPUT: &str = "input.3mf";
const OUTPUT: &str = "output.gcode.3mf";
const MAX_REPORT: u64 = 512 * 1024;
const MAX_FILE: u64 = 128 * 1024 * 1024;

/// How it says that it ended.
#[derive(Deserialize)]
struct Outcome {
    return_code: i64,
    #[serde(default)]
    error_string: String,
    #[serde(default)]
    plate_index: i64,
    #[serde(default)]
    sliced_plates: Vec<serde_json::Value>,
}

/// What this version always says, with a short name. Anything else is a reason to stop.
const USUAL: [(&str, Option<&str>); 4] = [
    (
        "[warning] [BambuStudio.cpp:1845 run] cli mode, Current BambuStudio Version 02.09.01.70",
        None,
    ),
    (
        "[warning] [BambuStudio.cpp:4326 run] no filament colors found in projects",
        Some("default_colour"),
    ),
    (
        "[warning] [SupportParameters.hpp:204 SupportParameters] tree support default to organic \
         support",
        Some("unused_support_kind"),
    ),
    // It puts the tool away with a number that it then complains about itself. The check of the
    // moves allows that number only there.
    (
        "[error] [GCodeProcessor.cpp:5973 process_T] Invalid T command (T65535).",
        Some("tool_put_away"),
    ),
];

/// The part of a line in its log after the time and the thread.
fn remark(line: &str) -> Option<String> {
    let rest = line.strip_prefix('[')?;
    let (time, rest) = rest.split_once("] [0x")?;
    let (thread, rest) = rest.split_once("] ")?;
    let plain = |byte: u8| byte.is_ascii_digit() || b" .:-".contains(&byte);
    let known = time.bytes().all(plain) && thread.bytes().all(|byte| byte.is_ascii_hexdigit());
    known.then(|| rest.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Whether a line says that something is wrong with the shapes.
fn is_about_shapes(line: &str) -> bool {
    const THINGS: [&str; 5] = ["object", "mesh", "part", "volume", "geometry"];
    const TROUBLE: [&str; 9] = [
        "lost", "skipped", "dropped", "removed", "empty", "vanish", "outside", "overlap",
        "conflict",
    ];
    const ALWAYS: [&str; 6] = [
        "geometry loss",
        "no layers",
        "no suitable objects",
        "gcode path conflict",
        "non-manifold",
        "non manifold",
    ];
    let line = line.to_lowercase();
    let near = |thing: &str| {
        line.match_indices(thing).any(|(at, _)| {
            let rest = &line[at + thing.len()..];
            let end = rest
                .char_indices()
                .nth(90)
                .map_or(rest.len(), |(end, _)| end);
            TROUBLE.iter().any(|trouble| rest[..end].contains(trouble))
        })
    };
    ALWAYS.iter().any(|known| line.contains(known)) || THINGS.into_iter().any(near)
}

fn is_failure(line: &str) -> bool {
    let line = line.to_lowercase();
    let known = [
        "[fatal]",
        "[error]",
        "fatal error",
        "segmentation fault",
        "uncaught exception",
    ];
    known.iter().any(|known| line.contains(known))
}

fn is_warning(line: &str) -> bool {
    let line = line.to_lowercase();
    line.contains("[warning]") || line.contains("[warn]")
}

/// Its own words, short enough to show.
fn quote(text: &str) -> String {
    let text: String = text.chars().filter(|letter| !letter.is_control()).collect();
    let text = text.trim();
    let short: String = text.chars().take(200).collect();
    if short.len() < text.len() {
        format!("“{short}…”")
    } else {
        format!("“{short}”")
    }
}

/// Decides whether it worked. A good exit code isn't enough: every line it wrote has to be known,
/// and its report has to be about this one plate.
pub fn judge(ended: &Ended, report: Option<&[u8]>) -> Result<(PlateReport, Vec<String>), Failure> {
    let failed = |words: &str| {
        Failure::refused(format!(
            "Bambu Studio couldn't slice this. It says: {words}"
        ))
    };
    let outcome: Option<Outcome> = report.and_then(|bytes| serde_json::from_slice(bytes).ok());
    // Its report is the clearest, if it says that something went wrong.
    if let Some(Outcome {
        return_code,
        error_string,
        ..
    }) = &outcome
        && *return_code != 0
        && !error_string.trim().is_empty()
    {
        return Err(failed(&quote(error_string)));
    }
    let mut notes = Vec::new();
    for line in ended.output.lines().chain(ended.errors.lines()) {
        let line = line.trim();
        let known = remark(line);
        let known = known.and_then(|text| USUAL.into_iter().find(|(usual, _)| *usual == text));
        if let Some((_, note)) = known {
            notes.extend(note.map(str::to_owned));
        } else if is_about_shapes(line) || is_failure(line) || is_warning(line) {
            // Without the time and the thread, if it has them.
            let text = remark(line).unwrap_or_else(|| line.to_owned());
            return Err(failed(&quote(&text)));
        }
    }
    notes.sort();
    notes.dedup();
    if ended.code != 0 {
        return Err(failed(&format!("error {}", ended.code as i32)));
    }
    let odd = || {
        let text =
            "Bambu Studio didn't report that it sliced this plate, so the result isn't used.";
        Failure::refused(text)
    };
    let outcome = outcome.filter(|_| ended.errors.trim().is_empty());
    let outcome = outcome.ok_or_else(odd)?;
    let good = outcome.return_code == 0
        && outcome.error_string == "Success."
        && matches!(outcome.plate_index, 0 | 1);
    let [plate] = &outcome.sliced_plates[..] else {
        return Err(odd());
    };
    let plate: PlateReport = serde_json::from_value(plate.clone()).map_err(|_| odd())?;
    if !plate.warning_message.is_empty() {
        return Err(failed(&quote(&plate.warning_message)));
    }
    if good && plate.id == 1 {
        Ok((plate, notes))
    } else {
        Err(odd())
    }
}

fn read(path: &Path, most: u64) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(facts) if facts.is_file() && facts.len() <= most => fs::read(path).map(Some),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Slices one plate in `stage`, which has to be new and empty. Returns the file it made, what it
/// says about it, and its usual remarks.
pub fn slice(
    engine: &Engine,
    profile: &Profile,
    input: &[u8],
    stage: &Path,
    container: &str,
    limits: &Limits,
) -> Result<(Vec<u8>, PlateReport, Vec<String>), Failure> {
    fs::write(
        stage.join("machine.json"),
        as_file(&profile.machine_settings),
    )?;
    fs::write(
        stage.join("process.json"),
        as_file(&profile.process_settings),
    )?;
    fs::write(
        stage.join("filament.json"),
        as_file(&profile.filament_settings),
    )?;
    fs::write(stage.join(INPUT), input)?;
    let (folder, settings) = (stage.display().to_string(), stage.join("config"));
    let (settings, triangles) = (settings.display().to_string(), MAX_TRIANGLES.to_string());
    // It stops by itself first, with a clearer message.
    let seconds = limits.time.as_secs().saturating_sub(20).max(1).to_string();
    let arguments = [
        "--datadir",
        &settings,
        "--debug",
        "2",
        "--load-settings",
        "machine.json;process.json",
        "--load-filaments",
        "filament.json",
        "--check-preset",
        "--arrange",
        "0",
        "--orient",
        "0",
        "--mstpp",
        &seconds,
        "--mtcpp",
        &triangles,
        "--outputdir",
        &folder,
        "--slice",
        "0",
        "--export-3mf",
        OUTPUT,
        INPUT,
    ];
    let ended = sandbox::run(&engine.program, &arguments, stage, container, limits);
    let ended = ended.map_err(|trouble| match trouble {
        Trouble::TooLong => Failure::refused(format!(
            "Slicing took more than {} minutes, so Studio stopped it. Try fewer or simpler parts.",
            limits.time.as_secs() / 60
        )),
        Trouble::TooMuchOutput => {
            Failure::refused("Bambu Studio kept complaining, so Studio stopped it.")
        }
        Trouble::Window => Failure::refused(
            "Bambu Studio opened a window instead of working in the background, so Studio stopped \
             it.",
        ),
        Trouble::Unavailable(error) => Failure::refused(format!(
            "Windows can't cut the slicer off from the network here, so Studio didn't start it. \
             ({error})"
        )),
    })?;
    let report = read(&stage.join("result.json"), MAX_REPORT)?;
    let (plate, notes) = judge(&ended, report.as_deref())?;
    let file = read(&stage.join(OUTPUT), MAX_FILE)?;
    let file = file.ok_or_else(|| {
        Failure::refused("Bambu Studio said that it was done, but there's no sliced file.")
    })?;
    Ok((file, plate, notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn report() -> Value {
        json!({ "return_code": 0, "error_string": "Success.", "plate_index": 1, "export_time": 3,
            "sliced_plates": [{ "id": 1, "warning_message": "", "triangle_count": 12,
                "total_predication": 953.9, "main_predication": 1.0, "filaments": [{ "id": 1,
                "filament_id": "GFA00", "total_used_g": 3.6, "main_used_g": 3.6 }] }] })
    }

    fn ended(output: &str) -> Ended {
        Ended {
            code: 0,
            output: output.to_owned(),
            errors: String::new(),
        }
    }

    fn reason(ended: &Ended, report: &Value) -> String {
        match judge(ended, Some(report.to_string().as_bytes())) {
            Err(Failure::Refused(reason)) => reason,
            other => panic!("{other:?}"),
        }
    }

    const PLAIN: &str = "\
        [2026-12-24 05:50:01.123456] [0x00001a2c] [warning] [BambuStudio.cpp:1845 run]    cli mode, \
        Current BambuStudio Version 02.09.01.70\n\
        [2026-12-24 05:50:01.123456] [0x00001a2c] [error]   [GCodeProcessor.cpp:5973 process_T] \
        Invalid T command (T65535).\n\
        [2026-12-24 05:50:01.123456] [0x00001a2c] [warning] [BambuStudio.cpp:4326 run] no filament \
        colors found in projects\n";

    #[test]
    fn its_usual_remarks_are_fine() {
        let bytes = report().to_string();
        let (plate, notes) = judge(&ended(PLAIN), Some(bytes.as_bytes())).unwrap();
        assert_eq!((plate.id, plate.triangle_count), (1, 12));
        assert_eq!(notes, ["default_colour", "tool_put_away"]);
        assert!(judge(&ended("Slicing 40%\n"), Some(bytes.as_bytes())).is_ok());
    }

    #[test]
    fn anything_else_it_says_is_a_reason_to_stop() {
        for (line, words) in [
            ("[fatal] invalid result", "“[fatal] invalid result”"),
            (
                "[warning] mesh removed during repair",
                "mesh removed during repair",
            ),
            (
                "[2026-01-01 01:01:01.1] [0x01] [warning] new words",
                "“[warning] new words”",
            ),
            (
                "Object 3 is partly outside of the bed",
                "outside of the bed",
            ),
            ("uncaught exception", "uncaught exception"),
            // Nearly a usual remark, but from somewhere else.
            (
                "[2026-01-01 01:01:01.1] [0x01] [error] [GCodeProcessor.cpp:1 process_T] Invalid T \
                 command (T65535).",
                "GCodeProcessor.cpp:1",
            ),
        ] {
            let reason = reason(&ended(&format!("{PLAIN}{line}\n")), &report());
            assert!(reason.contains(words), "{reason}");
        }
        let long = reason(&ended(&format!("[error] {}", "x".repeat(5000))), &report());
        assert!(long.ends_with("…”") && long.len() < 300);
    }

    #[test]
    fn its_report_has_to_be_about_this_plate() {
        let good = report();
        let change = |path: &str, value: Value| {
            let mut changed = good.clone();
            *changed.pointer_mut(path).unwrap() = value;
            changed
        };
        let odd = "didn't report that it sliced this plate";
        for (path, value) in [
            ("/plate_index", json!(2)),
            ("/error_string", json!("")),
            ("/sliced_plates", json!([])),
            ("/sliced_plates/0/id", json!(2)),
            ("/sliced_plates/0/filaments", json!("none")),
        ] {
            assert!(
                reason(&ended(""), &change(path, value)).contains(odd),
                "{path}"
            );
        }
        for missing in [None, Some(&b"{"[..]), Some(b"[]")] {
            assert!(judge(&ended(""), missing).is_err());
        }
        // Its own words say best what's wrong.
        let mut failed = change("/return_code", json!(-50));
        failed["error_string"] = json!("Some objects are too close to each other.\u{7}");
        let crashed = Ended {
            code: u32::MAX - 49,
            ..ended("[error] something else")
        };
        assert_eq!(
            reason(&crashed, &failed),
            "Bambu Studio couldn't slice this. It says: “Some objects are too close to each other.”"
        );
        let silent = Ended {
            code: 3,
            ..ended("")
        };
        assert!(reason(&silent, &good).ends_with("error 3"));
        let grumbling = Ended {
            errors: "hello".to_owned(),
            ..ended("")
        };
        assert!(reason(&grumbling, &good).contains(odd));
        let warned = change(
            "/sliced_plates/0/warning_message",
            json!("It may fall over."),
        );
        assert!(reason(&ended(""), &warned).contains("It may fall over."));
    }
}
