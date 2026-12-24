//! Where the library is, how large it is, and its backups.

use crate::{
    ChooseFile,
    backups::{Backups, until},
    engine::Engine,
    exports::reveal,
    text::{file_size, plural},
    theme::{self, named_button},
};
use eframe::egui::Ui;
use studio_core::{Error, OldLibrary};

pub struct LibraryFacts {
    files: usize,
    bytes: u64,
    old: Vec<OldLibrary>,
}

impl LibraryFacts {
    pub fn read(engine: &Engine) -> Result<Self, Error> {
        let files = engine.store.files()?;
        Ok(Self {
            files: files.len(),
            bytes: files.iter().map(|(_, size)| size).sum(),
            old: engine.store.old_libraries()?,
        })
    }

    pub fn show(
        &self,
        ui: &mut Ui,
        engine: &Engine,
        backups: &mut Backups,
        choose_file: &mut ChooseFile,
        problem: &mut Option<String>,
    ) {
        let place = engine.store.root();
        // Windows writes the whole path with something in front that nobody has to see.
        let shown = place.display().to_string();
        let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
        ui.label(format!(
            "It has {}, {} in all.",
            plural(self.files, "file"),
            file_size(self.bytes)
        ));
        ui.horizontal_wrapped(|ui| {
            ui.weak(shown);
            if ui.button("Show the folder").clicked() {
                let database = place.join("studio.sqlite3");
                *problem = reveal(&database).err().map(|error| error.to_string());
            }
        });
        ui.weak(
            "A backup has everything in it: each project with all its versions, your files, what was \
             printed, and your settings. Keys aren't in it. Keep it on another drive.",
        );
        ui.add_enabled_ui(!backups.is_busy(), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Make a backup…").clicked() {
                    backups.write(engine, choose_file);
                }
                if ui.button("Restore a backup…").clicked() {
                    backups.choose(choose_file);
                }
            });
            if !self.old.is_empty() {
                ui.separator();
                ui.label("Libraries that were replaced");
            }
            for old in &self.old {
                let name = &old.name;
                ui.horizontal(|ui| {
                    let text = format!("In use until {}, {}", until(old), file_size(old.bytes));
                    ui.label(text);
                    // Screen readers need to know which one each button is for.
                    if named_button(ui, "Use it again", &format!("Use it again: {name}")) {
                        backups.go_back(engine, name.clone());
                    }
                    if named_button(ui, "Delete it…", &format!("Delete it: {name}")) {
                        backups.ask_to_delete(old.clone());
                    }
                });
            }
        });
        if let Some(problem) = problem {
            ui.colored_label(theme::ERROR, problem);
        }
    }
}
