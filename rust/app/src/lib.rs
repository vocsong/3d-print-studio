//! The desktop window. Product rules belong in crates that don't depend on this one,
//! so they can be reused without a window.

use eframe::egui;

pub const TITLE: &str = "Vocs 3D Studio";

#[derive(Default)]
pub struct StudioApp;

impl eframe::App for StudioApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(TITLE);
            ui.label("Early build. Importing, editing and slicing aren't available here yet.");
            ui.label("Use the browser version for now.");
            ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
        });
    }
}
