// Release builds on Windows shouldn't open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use std::cell::Cell;
use studio_app::{StudioApp, TITLE};

/// Opens the window, waits until it has drawn, then closes it. Tests and installers use this
/// to prove the app starts on a machine.
const CHECK_WINDOW: &str = "--check-window";
const CHECK_FRAMES: u32 = 3;

struct WindowCheck<'a> {
    app: StudioApp,
    frames: &'a Cell<u32>,
}

impl eframe::App for WindowCheck<'_> {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        self.frames.set(self.frames.get() + 1);
        if self.frames.get() < CHECK_FRAMES {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    if std::env::args().nth(1).as_deref() == Some(CHECK_WINDOW) {
        let frames = Cell::new(0);
        let check = WindowCheck {
            app: StudioApp,
            frames: &frames,
        };
        eframe::run_native(TITLE, options, Box::new(|_| Ok(Box::new(check))))?;
        // The system may draw once more after the close request.
        if frames.get() < CHECK_FRAMES {
            eprintln!("window closed after {} frames", frames.get());
            std::process::exit(1);
        }
        println!("window drew");
        return Ok(());
    }
    eframe::run_native(TITLE, options, Box::new(|_| Ok(Box::new(StudioApp))))
}
