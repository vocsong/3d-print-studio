//! Every version of a project, and the way back to each.

use crate::{text::ago, theme};
use eframe::egui::{RichText, ScrollArea, Ui};
use serde_json::Value;
use studio_core::Version;
use studio_edit::Edit;

pub enum Wish {
    GoBack(i64),
    /// With the one that's there now.
    Compare(i64),
}

pub fn show(ui: &mut Ui, versions: &[Version], now: i64) -> Option<Wish> {
    let mut picked = None;
    ui.strong("Versions");
    ui.weak("Going back adds a new version, so nothing is ever lost.");
    let list = ScrollArea::vertical().max_height(420.0);
    list.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.spacing_mut().button_padding.y = 3.0;
        ui.spacing_mut().interact_size.y = 26.0;
        for version in versions {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}", version.number)).strong());
                ui.label(describe(&version.operation));
                ui.weak(ago(&version.created_at));
                if version.number == now {
                    ui.colored_label(theme::ACCENT, "This one");
                } else {
                    let name = format!("Go back to version {}", version.number);
                    if theme::named_button(ui, "Go back", &name) {
                        picked = Some(Wish::GoBack(version.number));
                    }
                    let name = format!("Compare version {}", version.number);
                    if theme::named_button(ui, "Compare", &name) {
                        picked = Some(Wish::Compare(version.number));
                    }
                }
            });
        }
    });
    picked
}

fn describe(operation: &Value) -> String {
    let to = |text: &str| match operation["revision"].as_i64() {
        Some(revision) => format!("{text} version {revision}"),
        None => text.to_owned(),
    };
    match operation["operation"].as_str() {
        Some("create") => "Created".to_owned(),
        Some("import") => "Imported a file".to_owned(),
        Some("undo") => to("Undid back to"),
        Some("redo") => to("Redid"),
        Some("restore") => to("Went back to"),
        Some("edit") => {
            let edit = serde_json::from_value::<Edit>(operation["edit"].clone());
            edit.map_or_else(|_| "Changed".to_owned(), |edit| edit.summary())
        }
        _ => "Changed".to_owned(),
    }
}
