// Release builds on Windows shouldn't open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "macos")]
mod mac;
mod tell;

use eframe::egui;
use serde_json::Value;
use std::{
    cell::Cell,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    thread,
    time::Duration,
};
use studio_app::{Choose, ChooseFile, Engine, Inbox, Outside, StudioApp, TITLE};
use studio_core::{Error, Store};
use studio_ops::{Log, Place, Places, closed, watch};
use studio_worker::{Failure, Output, WORKER_FLAG, Worker, run_worker};

/// Opens the window, waits until it has drawn, then closes it. Tests and installers use this
/// to prove the app starts on a machine.
const CHECK_WINDOW: &str = "--check-window";
const CHECK_FRAMES: u32 = 3;
/// Shows a message, and looks whether the system took it. That needs an installed Studio.
const CHECK_MESSAGE: &str = "--check-message";
/// Keeps the library somewhere else, such as another drive.
const DATA_FOLDER: &str = "STUDIO_DATA_FOLDER";
/// Where Bambu Studio is, if that isn't the usual place.
const SLICER_FOLDER: &str = "STUDIO_SLICER_FOLDER";

struct WindowCheck<'a> {
    app: StudioApp,
    frames: &'a Cell<u32>,
}

/// The app, and a note in the log when it closes.
struct Noted(StudioApp);

impl eframe::App for Noted {
    fn logic(&mut self, context: &egui::Context, frame: &mut eframe::Frame) {
        self.0.logic(context, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.0.ui(ui, frame);
    }

    fn on_exit(&mut self) {
        closed();
    }
}

impl eframe::App for WindowCheck<'_> {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        self.frames.set(self.frames.get() + 1);
        if self.frames.get() < CHECK_FRAMES {
            ui.ctx().request_repaint();
            return;
        }
        // On a Mac this only gets to the end if quitting asks the window first.
        #[cfg(target_os = "macos")]
        mac::quit();
        #[cfg(not(target_os = "macos"))]
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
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
    if arguments.first().is_some_and(|flag| flag == CHECK_MESSAGE) {
        return match tell::check() {
            Ok(said) => {
                println!("{said}");
                ExitCode::SUCCESS
            }
            Err(problem) => {
                eprintln!("{problem}");
                ExitCode::FAILURE
            }
        };
    }
    let check = arguments.first().is_some_and(|flag| flag == CHECK_WINDOW);
    let shown = if check {
        check_window()
    } else {
        show_window(files(&arguments))
    };
    match shown {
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

/// The files that Studio should open, as the system says when somebody double-clicks one.
fn files(arguments: &[OsString]) -> Vec<PathBuf> {
    let files = arguments
        .iter()
        .filter(|text| !text.to_string_lossy().starts_with("--"));
    // Another Studio may open it, and that one is in another folder.
    let files = files.filter_map(|file| std::path::absolute(file).ok());
    files.collect()
}

fn options() -> eframe::NativeOptions {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icon/window.png"));
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon.expect("the icon is a picture"))
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        // The app looks for them itself, so the tests do too.
        system_font_fallback: false,
        ..Default::default()
    }
}

fn check_window() -> eframe::Result {
    let frames = Cell::new(0);
    // Never touches the user's library.
    let folder = env::temp_dir().join(format!("vocs-studio-check-{}", std::process::id()));
    #[cfg(target_os = "macos")]
    mac::prepare(Inbox::default());
    let result = eframe::run_native(
        TITLE,
        options(),
        Box::new(|context| {
            #[cfg(target_os = "macos")]
            mac::ask_before_quitting(&context.egui_ctx, Arc::new(true.into()));
            let places = Places::fixed(folder.clone());
            Ok(Box::new(WindowCheck {
                app: open(context, places, None, Inbox::default()),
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
    Ok(())
}

/// Takes the library, if it's there. That happens before there's a window, because the system may
/// start several Studios at the same moment. `None` if another one has it and takes the files.
fn take_library(places: &Places, files: &[PathBuf]) -> Option<First> {
    let Place::There(folder) = places.look() else {
        return Some(None);
    };
    let store = Store::open(&folder);
    if matches!(store, Err(Error::InUse)) {
        #[cfg(windows)]
        let_others_come_to_the_front();
        if places.pass_on(files).unwrap_or(false) {
            return None;
        }
    }
    Some(Some((folder, store)))
}

/// A library that was opened before there was a window, and its folder.
type First = Option<(PathBuf, Result<Store, Error>)>;

/// Windows only lets the program do that which somebody has just used, or one that it allows to.
#[cfg(windows)]
#[allow(unsafe_code)]
fn let_others_come_to_the_front() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: it takes a number, and this one stands for every program.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Opens what other Studios pass on, as long as this one runs.
fn listen(places: Places, inbox: Inbox) {
    thread::spawn(move || {
        loop {
            if let Some(files) = places.passed_on() {
                inbox.add(files);
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

fn show_window(files: Vec<PathBuf>) -> eframe::Result {
    let given = env::var_os(DATA_FOLDER).filter(|folder| !folder.is_empty());
    let places = match (given, app_data()) {
        (Some(folder), _) => Places::fixed(folder.into()),
        (None, Some(data)) => Places::new(data.join(TITLE)),
        (None, None) => {
            eprintln!("this computer has no folder for app data");
            std::process::exit(1);
        }
    };
    watch();
    let Some(first) = take_library(&places, &files) else {
        return Ok(());
    };
    let inbox = Inbox::default();
    if !files.is_empty() {
        inbox.add(files);
    }
    listen(places.clone(), inbox.clone());
    #[cfg(target_os = "macos")]
    mac::prepare(inbox.clone());
    eframe::run_native(
        TITLE,
        options(),
        Box::new(|context| {
            let app = open(context, places, first, inbox);
            #[cfg(target_os = "macos")]
            mac::ask_before_quitting(&context.egui_ctx, app.asks());
            Ok(Box::new(Noted(app)))
        }),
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

fn open(
    context: &eframe::CreationContext<'_>,
    places: Places,
    mut first: First,
    inbox: Inbox,
) -> StudioApp {
    let egui = context.egui_ctx.clone();
    let mut start = move |folder: &Path| {
        let store = match first.take() {
            Some((taken, store)) if taken == folder => store?,
            _ => Store::open(folder)?,
        };
        let context = egui.clone();
        let wake = Arc::new(move || context.request_repaint());
        let slicer = env::var_os(SLICER_FOLDER).filter(|folder| !folder.is_empty());
        let slicer = slicer.map(PathBuf::from);
        Engine::start(store, Worker::this_program()?, slicer, wake)
    };
    let engine = Box::new(move |folder: &Path| {
        // Another library may be there now, or it's in another place.
        closed();
        let (log, engine) = (Log::new(folder), start(folder));
        match &engine {
            Ok(_) => log.opened(),
            // Then another window has it open, and the log is that one's.
            Err(Error::InUse) => {}
            Err(error) => log.did_not_open(error),
        }
        engine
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
            Choose::Folder(title) => window.set_title(title).pick_folder(),
            Choose::Save { name, ending } => window
                .set_title("Save")
                .add_filter(kind_of_file(ending), &[ending])
                .set_file_name(name)
                .save_file(),
        }
    });
    let window = context.egui_ctx.clone();
    let outside = Outside {
        choose_file,
        // If the system shows no messages, the window's button still asks for attention.
        tell: Box::new(move |title, text| drop(tell::tell(title, text, Some(&window)))),
        inbox,
    };
    StudioApp::new(context, places, engine, outside)
}
