//! A report for somebody who helps.

use crate::{
    Choose, ChooseFile,
    engine::{Engine, Working},
    text::today,
    theme,
};
use eframe::egui::{RichText, ScrollArea, Ui};
use std::{io::Write as _, mem, path::Path};
use studio_core::{Error, place_file};

#[derive(Default)]
pub struct ReportForm {
    /// What draws the window. Only that knows.
    pub graphics: String,
    work: Option<Working<String>>,
    text: Option<String>,
    /// It was just made, so the page moves to where it is.
    new: bool,
    /// What came of the last button, or why it didn't work.
    ended: Option<Result<&'static str, String>>,
}

fn save(path: &Path, text: &str) -> Result<(), Error> {
    let write = |file: &mut std::fs::File| Ok(file.write_all(text.as_bytes())?);
    place_file(path, write, &|| Ok(()))
}

impl ReportForm {
    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, choose_file: &mut ChooseFile) {
        ui.weak(
            "A report says what somebody who helps you needs to know: which versions and graphics \
             you have, how much is in your library, and when Studio crashed. There are no names, \
             places, addresses or keys in it, and it isn't sent anywhere.",
        );
        if let Some(answer) = self.work.as_ref().and_then(Working::answer) {
            self.work = None;
            match answer {
                Ok(text) => (self.text, self.new) = (Some(text), true),
                Err(problem) => self.ended = Some(Err(problem)),
            }
        }
        if self.work.is_some() {
            ui.spinner();
        } else {
            ui.horizontal_wrapped(|ui| {
                let name = match self.text {
                    None => "Make a report",
                    Some(_) => "Make it again",
                };
                if ui.button(name).clicked() {
                    self.ended = None;
                    self.work = Some(engine.report(self.graphics.clone()));
                }
                let Some(text) = &self.text else { return };
                if ui.button("Copy it").clicked() {
                    ui.ctx().copy_text(text.clone());
                    self.ended = Some(Ok("It's copied. You can paste it into a message now."));
                }
                if ui.button("Save it…").clicked() {
                    let name = format!("Vocs 3D Studio report {}.txt", today());
                    let ending = "txt";
                    if let Some(path) = choose_file(Choose::Save { name, ending }) {
                        let saved = save(&path, text).map_err(|error| error.to_string());
                        self.ended = Some(saved.map(|()| "It's saved."));
                    }
                }
            });
        }
        match &self.ended {
            None => {}
            Some(Ok(done)) => {
                ui.label(*done);
            }
            Some(Err(problem)) => {
                ui.colored_label(theme::ERROR, problem);
            }
        }
        if let Some(text) = &self.text {
            let card = theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                // The page scrolls too, and without a minimum this gets what's left of it.
                let lines = ScrollArea::vertical().id_salt("report");
                let lines = lines.max_height(320.0).min_scrolled_height(320.0);
                lines.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(text).monospace().size(12.0));
                });
            });
            if mem::take(&mut self.new) {
                card.response.scroll_to_me(None);
            }
        }
    }
}
