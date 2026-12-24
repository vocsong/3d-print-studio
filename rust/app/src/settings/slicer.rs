//! Where Bambu Studio is.

use crate::{Choose, ChooseFile, engine::Engine, theme};
use eframe::egui::Ui;
use studio_slicer::readable;

/// Only Windows can slice so far, so only there is anything to choose.
const HERE: bool = cfg!(windows);

pub fn show(
    ui: &mut Ui,
    engine: &Engine,
    choose_file: &mut ChooseFile,
    problem: &mut Option<String>,
) {
    let found = engine.slicer();
    match &found {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking for Bambu Studio…");
            });
        }
        Some(Err(why)) => {
            ui.colored_label(theme::WARNING, why);
        }
        Some(Ok(slicer)) => {
            ui.label(format!(
                "Bambu Studio {} is there.",
                readable(&slicer.version)
            ));
            if let Some(folder) = slicer.program.parent() {
                ui.weak(folder.display().to_string());
            }
        }
    }
    let place = engine.slicer_place();
    if place.fixed {
        ui.weak("STUDIO_SLICER_FOLDER says where it is, so it can't be chosen here.");
    } else if HERE {
        ui.horizontal_wrapped(|ui| {
            let mut choice = None;
            if ui.button("Choose its folder…").clicked() {
                let title = "Choose the folder with Bambu Studio in it";
                choice = choose_file(Choose::Folder(title)).map(Some);
            }
            if place.folder.is_some() && ui.button("Use the usual place").clicked() {
                choice = Some(None);
            }
            if found.is_some() && ui.button("Look again").clicked() {
                engine.look_for_slicer_again();
            }
            if let Some(folder) = choice {
                let chosen = engine.choose_slicer_folder(folder);
                *problem = chosen.err().map(|error| error.to_string());
            }
        });
    }
    if let Some(problem) = problem {
        ui.colored_label(theme::ERROR, problem);
    }
}
