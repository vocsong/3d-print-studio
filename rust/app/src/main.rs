// Release builds on Windows shouldn't open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use std::{cell::Cell, env, path::Path, process::ExitCode};
use studio_app::{StudioApp, TITLE};
use studio_import::{WORKER_FLAG, run_worker};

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

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    // The app starts itself like this to read model files. See `studio_import`.
    if let [flag, folder] = &arguments[..]
        && flag == WORKER_FLAG
    {
        return run_worker(Path::new(folder));
    }
    let check = arguments.first().is_some_and(|flag| flag == CHECK_WINDOW);
    match show_window(check) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn show_window(check: bool) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    if check {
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
