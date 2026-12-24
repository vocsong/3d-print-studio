//! Saving files for other programs: asking where, and showing how it went.

use crate::{
    Choose, ChooseFile,
    engine::{Engine, Working},
    theme,
};
use eframe::egui::Ui;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};
use studio_core::{AssetId, Project};
use studio_export::{Export, Exported};
use studio_ops::PROJECT_ENDING;
use studio_scene::Scene;

/// Files that are being written, and ones that have just been.
#[derive(Default)]
pub struct Exports(Vec<One>);

struct One {
    path: PathBuf,
    state: State,
    /// Something else that went wrong. The file is fine.
    problem: Option<String>,
}

enum State {
    Writing(Working<Exported>),
    Done(Exported),
    Failed(String),
}

impl Exports {
    /// Lets the user pick a place, and starts writing. `name` is what it's about.
    pub fn choose(
        &mut self,
        engine: &Engine,
        choose_file: &mut ChooseFile,
        scene: &Scene<i64>,
        what: Export,
        name: &str,
    ) {
        let ending = what.ending();
        self.start(choose_file, name, ending, |path| {
            engine.export(scene.clone(), what, path)
        });
    }

    /// The same for a whole project, with its versions.
    pub fn choose_project(
        &mut self,
        engine: &Engine,
        choose_file: &mut ChooseFile,
        project: &Project,
    ) {
        self.start(choose_file, &project.title, PROJECT_ENDING, |path| {
            engine.save_project(project.id, path)
        });
    }

    /// The same for a file from the library that's for printing.
    pub fn choose_sliced(
        &mut self,
        engine: &Engine,
        choose_file: &mut ChooseFile,
        file: AssetId,
        name: &str,
    ) {
        self.choose_copy(engine, choose_file, file, name, "gcode.3mf");
    }

    /// The same for any file from the library. `name` comes without its ending.
    pub fn choose_copy(
        &mut self,
        engine: &Engine,
        choose_file: &mut ChooseFile,
        file: AssetId,
        name: &str,
        ending: &'static str,
    ) {
        self.start(choose_file, name, ending, |path| {
            engine.export_file(file, path)
        });
    }

    fn start(
        &mut self,
        choose_file: &mut ChooseFile,
        name: &str,
        ending: &'static str,
        write: impl FnOnce(PathBuf) -> Working<Exported>,
    ) {
        let name = format!("{}.{ending}", file_name(name));
        let Some(path) = choose_file(Choose::Save { name, ending }) else {
            return;
        };
        // Whoever opens it goes by this. Bambu Studio and printers know a sliced file from a
        // project by both of its endings.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let right = name.to_lowercase().ends_with(&format!(".{ending}"));
        let state = if right {
            State::Writing(write(path.clone()))
        } else {
            State::Failed(format!("Its name has to end with .{ending}."))
        };
        // The one before it is out of date. If it's still being written, that stops.
        self.0.retain(|one| one.path != path);
        self.0.push(One {
            path,
            state,
            problem: None,
        });
    }

    /// Notices what's done.
    pub fn receive(&mut self) {
        for one in &mut self.0 {
            if let State::Writing(work) = &one.state
                && let Some(answer) = work.answer()
            {
                one.state = answer.map_or_else(State::Failed, State::Done);
            }
        }
    }

    pub fn going_on(&self) -> impl Iterator<Item = String> {
        let writing = self.0.iter();
        let writing = writing.filter(|one| matches!(one.state, State::Writing(_)));
        writing.map(|one| {
            let name = one.path.file_name().unwrap_or_default();
            format!("Writing {}", name.to_string_lossy())
        })
    }

    pub fn failures(&self) -> usize {
        let failed = self.0.iter();
        failed
            .filter(|one| matches!(one.state, State::Failed(_)))
            .count()
    }

    /// Goes in the sidebar, like imports.
    pub fn show(&mut self, ui: &mut Ui) {
        self.receive();
        self.0.retain_mut(|one| {
            let frame = theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                one.show(ui)
            });
            frame.inner
        });
    }
}

impl One {
    /// Returns false once the user has seen it.
    fn show(&mut self, ui: &mut Ui) -> bool {
        let name = self.path.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        match &self.state {
            State::Writing(_) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(format!("Writing {name}…"));
                });
                !ui.button("Cancel").clicked()
            }
            State::Failed(reason) => {
                let text = format!("{name} wasn't saved. {reason}");
                ui.colored_label(theme::ERROR, text);
                !ui.button("Dismiss").clicked()
            }
            State::Done(Exported { notes }) => {
                ui.label(format!("{name} is saved."));
                let mut keep = true;
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Show in folder").clicked() {
                        self.problem = reveal(&self.path).err().map(|error| error.to_string());
                    }
                    keep = !ui.button("Dismiss").clicked();
                });
                if let Some(problem) = &self.problem {
                    ui.colored_label(theme::ERROR, format!("The folder didn't open. {problem}"));
                }
                // Below the buttons, because there can be more than fits in a small window.
                for note in notes {
                    ui.weak(note);
                }
                keep
            }
        }
    }
}

/// A name that every system takes for a file.
fn file_name(name: &str) -> String {
    let safe = name.chars().map(|letter| match letter {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
        letter if letter.is_control() => '-',
        letter => letter,
    });
    let name: String = safe.take(80).collect();
    // Windows drops these at the end, and hides nothing worse than a file that starts with a dot.
    let name = name.trim_matches(['.', ' ']);
    const TAKEN: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    let upper = name.to_uppercase();
    let port = |kind: &str| {
        let number = upper.strip_prefix(kind);
        number.is_some_and(|number| number.len() == 1 && number.as_bytes()[0].is_ascii_digit())
    };
    if name.is_empty() {
        "Model".to_owned()
    } else if TAKEN.contains(&upper.as_str()) || port("COM") || port("LPT") {
        format!("{name}-")
    } else {
        name.to_owned()
    }
}

/// Opens the system's file window with this file picked.
pub fn reveal(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt as _;
        let mut command = Command::new("explorer.exe");
        // It has its own way of reading quotes. A path can't have any.
        command.raw_arg(format!("/select,\"{}\"", path.display()));
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    };
    command.spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggested_name_works_on_every_system() {
        for (name, file) in [
            ("Lamp", "Lamp"),
            ("Lamp - Plate 1", "Lamp - Plate 1"),
            ("a/b\\c: \"d\" <e>|f?*", "a-b-c- -d- -e--f--"),
            (" .hidden. ", "hidden"),
            ("line\nbreak", "line-break"),
            ("", "Model"),
            ("...", "Model"),
            ("nul", "nul-"),
            ("COM1", "COM1-"),
            ("COMB", "COMB"),
            ("台灯", "台灯"),
        ] {
            assert_eq!(file_name(name), file, "{name:?}");
        }
        assert_eq!(file_name(&"x".repeat(500)).len(), 80);
    }
}
