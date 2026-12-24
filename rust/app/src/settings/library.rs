//! Where the library is, how large it is, and its backups.

use crate::{
    ChooseFile,
    backups::{Backups, until},
    engine::{Engine, Working},
    exports::reveal,
    text::{OLD_WORK, days_ago, file_size, plural},
    theme::{self, named_button},
};
use eframe::egui::Ui;
use std::path::PathBuf;
use studio_core::{Amount, Error, OldLibrary};
use studio_ops::Places;

pub struct LibraryFacts {
    files: usize,
    bytes: u64,
    old: Vec<OldLibrary>,
    /// Stored files that nothing uses. Counting them can take a moment.
    counting: Working<Amount>,
    unused: Amount,
    /// Files that were sliced or couldn't be imported long ago.
    counting_old: Working<Amount>,
    old_work: Amount,
    can_move: bool,
    /// Libraries that are still where this one was before it moved.
    before: Vec<PathBuf>,
}

impl LibraryFacts {
    pub fn read(engine: &Engine, places: &Places) -> Result<Self, Error> {
        let files = engine.store.files()?;
        Ok(Self {
            files: files.len(),
            bytes: files.iter().map(|(_, size)| size).sum(),
            old: engine.store.old_libraries()?,
            counting: engine.count_unused(),
            unused: Amount::default(),
            counting_old: engine.count_old_work(days_ago(OLD_WORK)),
            old_work: Amount::default(),
            can_move: !places.is_fixed(),
            before: places.before(),
        })
    }

    pub fn show(
        &mut self,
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
            let button = eframe::egui::Button::new("Move it…");
            if self.can_move && ui.add_enabled(!backups.is_busy(), button).clicked() {
                backups.choose_place(engine, choose_file);
            }
        });
        for before in &self.before {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "One from before it moved is still in {}.",
                    before.display()
                ));
                let button = eframe::egui::Button::new("Delete that one…");
                if ui.add_enabled(!backups.is_busy(), button).clicked() {
                    backups.ask_to_delete_before(before.clone());
                }
            });
        }
        if let Some(Ok(unused)) = self.counting.answer() {
            self.unused = unused;
        }
        if self.unused.files > 0 {
            ui.horizontal_wrapped(|ui| {
                let (files, size) = (self.unused.files, file_size(self.unused.bytes));
                ui.label(format!("Nothing uses {} of {size}.", plural(files, "file")));
                let delete = eframe::egui::Button::new("Delete them…");
                if ui.add_enabled(!backups.is_busy(), delete).clicked() {
                    backups.ask_to_tidy(self.unused);
                }
            });
        }
        if let Some(Ok(old)) = self.counting_old.answer() {
            self.old_work = old;
        }
        if self.old_work.files > 0 {
            ui.horizontal_wrapped(|ui| {
                let size = file_size(self.old_work.bytes);
                ui.label(format!(
                    "Sliced files and failed imports from more than {OLD_WORK} days ago take {size}."
                ));
                let delete = eframe::egui::Button::new("Delete old files…");
                if ui.add_enabled(!backups.is_busy(), delete).clicked() {
                    backups.ask_to_delete_old_work(self.old_work);
                }
            });
        }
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
