// Release builds on Windows shouldn't open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use serde_json::Value;
use std::{
    cell::Cell,
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};
use studio_app::{Choose, ChooseFile, Engine, StudioApp, TITLE};
use studio_core::{Error, Store};
use studio_worker::{Failure, Output, WORKER_FLAG, Worker, run_worker};

/// Opens the window, waits until it has drawn, then closes it. Tests and installers use this
/// to prove the app starts on a machine.
const CHECK_WINDOW: &str = "--check-window";
const CHECK_FRAMES: u32 = 3;
/// Keeps the library somewhere else, such as another drive.
const DATA_FOLDER: &str = "STUDIO_DATA_FOLDER";
/// Where Bambu Studio is, if that isn't the usual place.
const SLICER_FOLDER: &str = "STUDIO_SLICER_FOLDER";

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
    // The app starts itself like this for risky work. See `studio_worker`.
    if let [flag, folder] = &arguments[..]
        && flag == WORKER_FLAG
    {
        return run_worker(Path::new(folder), work);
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

/// What this program does as the worker.
fn work(kind: &str, request: Value, folder: &Path, made: &mut Output) -> Result<Value, Failure> {
    match kind {
        studio_import::IMPORT => studio_import::work(request, folder, made),
        studio_edit::EDIT => studio_edit::work(request, folder, made),
        studio_export::EXPORT => studio_export::work(request, folder, made),
        studio_inspect::INSPECT => studio_inspect::work(request, folder, made),
        studio_inspect::MEASURE => studio_inspect::measure(request, folder, made),
        studio_slicer::SLICE => studio_slicer::work(request, folder, made),
        _ => Err(Failure::refused("This Studio can't do that.")),
    }
}

fn show_window(check: bool) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        // The app looks for them itself, so the tests do too.
        system_font_fallback: false,
        ..Default::default()
    };
    if check {
        let frames = Cell::new(0);
        // Never touches the user's library.
        let folder = env::temp_dir().join(format!("vocs-studio-check-{}", std::process::id()));
        let result = eframe::run_native(
            TITLE,
            options,
            Box::new(|context| {
                Ok(Box::new(WindowCheck {
                    app: open(context, Some(folder.clone())),
                    frames: &frames,
                }))
            }),
        );
        let _ = fs::remove_dir_all(&folder);
        result?;
        // The system may draw once more after the close request.
        if frames.get() < CHECK_FRAMES {
            eprintln!("window closed after {} frames", frames.get());
            std::process::exit(1);
        }
        println!("window drew");
        return Ok(());
    }
    let folder = env::var_os(DATA_FOLDER)
        .filter(|folder| !folder.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(app_data()?.join(TITLE)));
    eframe::run_native(
        TITLE,
        options,
        Box::new(|context| Ok(Box::new(open(context, folder)))),
    )
}

/// What the system's window calls files with this ending.
fn kind_of_file(ending: &str) -> String {
    match ending {
        studio_ops::PROJECT_ENDING => "Studio project".to_owned(),
        studio_ops::BACKUP_ENDING => "Studio backup".to_owned(),
        _ => format!("{} file", ending.to_uppercase()),
    }
}

/// Where this system keeps what apps save for one user.
fn app_data() -> Option<PathBuf> {
    let folder = if cfg!(windows) {
        PathBuf::from(env::var_os("LOCALAPPDATA")?)
    } else {
        env::home_dir()?.join("Library/Application Support")
    };
    // Anything else would depend on where the app was started from.
    folder.is_absolute().then_some(folder)
}

fn open(context: &eframe::CreationContext<'_>, folder: Option<PathBuf>) -> StudioApp {
    let egui = context.egui_ctx.clone();
    let engine = Box::new(move || {
        let folder = folder.as_ref();
        let store = Store::open(folder.ok_or(Error::NotFound("folder for app data"))?)?;
        let context = egui.clone();
        let wake = Arc::new(move || context.request_repaint());
        let slicer = env::var_os(SLICER_FOLDER).filter(|folder| !folder.is_empty());
        let slicer = slicer.map(PathBuf::from);
        Engine::start(store, Worker::this_program()?, slicer, wake)
    });
    let choose_file: ChooseFile = Box::new(|kind| {
        let window = rfd::FileDialog::new();
        match kind {
            Choose::Model => window
                .set_title("Import a model")
                .add_filter(
                    "3D models and Studio projects",
                    &[
                        "stl",
                        "step",
                        "stp",
                        "3mf",
                        "glb",
                        "gltf",
                        studio_ops::PROJECT_ENDING,
                    ],
                )
                .pick_file(),
            Choose::Picture => window
                .set_title("Choose a picture")
                .add_filter("Pictures", &["png", "jpg", "jpeg"])
                .pick_file(),
            // Not every system can filter by both endings of `.gcode.3mf`.
            Choose::PrintFile => window
                .set_title("Keep a print file")
                .add_filter("Sliced files", &["gcode", "3mf"])
                .pick_file(),
            Choose::Backup => window
                .set_title("Restore a backup")
                .add_filter("Studio backups", &[studio_ops::BACKUP_ENDING])
                .pick_file(),
            Choose::Save { name, ending } => window
                .set_title("Save")
                .add_filter(kind_of_file(ending), &[ending])
                .set_file_name(name)
                .save_file(),
        }
    });
    StudioApp::new(context, engine, choose_file)
}
