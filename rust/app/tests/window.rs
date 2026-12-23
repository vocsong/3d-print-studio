use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable as _};
use std::{
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};
use studio_app::{Engine, StudioApp, TITLE};
use studio_core::{Error, Store};
use studio_import::{Limits, Worker};
use studio_reference::repository;

/// Windows' own software renderer crashes when several windows draw at once, so the tests take
/// turns.
static TURN: Mutex<()> = Mutex::new(());

struct Window {
    harness: Harness<'static, StudioApp>,
    // Last, so the window is gone before the next one opens.
    _turn: MutexGuard<'static, ()>,
}

impl Deref for Window {
    type Target = Harness<'static, StudioApp>;

    fn deref(&self) -> &Self::Target {
        &self.harness
    }
}

impl DerefMut for Window {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.harness
    }
}

/// The file the user will pick next.
type Picked = Arc<Mutex<Option<PathBuf>>>;

fn open(folder: &Path) -> (Window, Picked) {
    let picked = Picked::default();
    let (choice, folder) = (picked.clone(), folder.to_owned());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let harness = Harness::builder()
        .with_size([1280.0, 800.0])
        .wgpu()
        .build_eframe(move |context| {
            let egui = context.egui_ctx.clone();
            let engine = Store::open(&folder).and_then(|store| {
                let worker = Worker {
                    program: env!("CARGO_BIN_EXE_vocs-3d-studio").into(),
                    limits: Limits::default(),
                };
                Engine::start(store, worker, Arc::new(move || egui.request_repaint()))
            });
            let choose = Box::new(move || choice.lock().unwrap().take());
            StudioApp::new(context, engine, choose)
        });
    let window = Window {
        harness,
        _turn: turn,
    };
    (window, picked)
}

/// Draws until this text shows up. Imports run in the background, so they take a moment.
fn wait_for(window: &mut Window, text: &str) {
    wait_until(window, |window| {
        window.query_by_label_contains(text).is_some()
    });
}

fn wait_until(window: &mut Window, ready: impl Fn(&Window) -> bool) {
    let started = Instant::now();
    loop {
        window.run_steps(2);
        if ready(window) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "it never happened"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn click(window: &mut Window, label: &str) {
    window.get_by_label(label).click();
    window.run_steps(4);
}

fn type_into(window: &mut Window, label: &str, text: &str) {
    let find = |window: &Window| {
        window
            .get_by_role_and_label(egui::accesskit::Role::TextInput, label)
            .focus()
    };
    find(window);
    window.run_steps(2);
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(1);
    window
        .get_by_role_and_label(egui::accesskit::Role::TextInput, label)
        .type_text(text);
    window.run_steps(3);
}

/// Set STUDIO_SHOTS to a folder to look at the screens.
fn shot(window: &mut Window, name: &str) {
    let image = window.render().expect("the window should render");
    if let Some(folder) = std::env::var_os("STUDIO_SHOTS") {
        image
            .save(Path::new(&folder).join(format!("{name}.png")))
            .unwrap();
    }
    let background = *image.get_pixel(image.width() - 3, image.height() - 3);
    let drawn = image.pixels().filter(|pixel| **pixel != background).count();
    assert!(drawn > 5000, "{name}: only {drawn} pixels were drawn");
}

#[test]
fn a_model_can_be_imported_tagged_found_and_opened_again_after_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    window.get_by_label(TITLE);
    window.get_by_label("Your library is empty.");
    shot(&mut window, "empty");

    *picked.lock().unwrap() = Some(repository().join("tests/fixtures/solid-bounds-cylinder.step"));
    click(&mut window, "Import model");
    wait_for(
        &mut window,
        "solid-bounds-cylinder.step is in your library.",
    );
    // STL files don't say which unit they use, so Studio asks.
    *picked.lock().unwrap() = Some(repository().join("rust/reference/inputs/cube-binary.stl"));
    click(&mut window, "Import model");
    window.get_by_label("Which unit does this file use?");
    shot(&mut window, "unit");
    click(&mut window, "Inches");
    click(&mut window, "Import");
    wait_for(&mut window, "cube-binary.stl is in your library.");

    click(&mut window, "Details of solid-bounds-cylinder");
    window.get_by_label("solid-bounds-cylinder.step");
    type_into(&mut window, "Project name", "Round spacer");
    type_into(&mut window, "Collection name", "Workshop");
    type_into(&mut window, "Tags, separated by commas", "spacer, metal");
    shot(&mut window, "details");
    click(&mut window, "Save");
    window.get_by_label("Round spacer");
    for name in [
        "Cable clip for the desk with a rather long name that goes on",
        "Vase",
        "Hook",
    ] {
        click(&mut window, "New project");
        type_into(&mut window, "Project name", name);
        click(&mut window, "Create");
        click(&mut window, "Library");
    }
    shot(&mut window, "library");

    drop(window);
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    // Finished imports from last time aren't news.
    assert!(
        window
            .query_by_label_contains("is in your library")
            .is_none()
    );
    type_into(&mut window, "Search", "METAL");
    window.get_by_label("Round spacer");
    assert!(window.query_by_label("cube-binary").is_none());
    type_into(&mut window, "Search", "nothing like it");
    window.get_by_label("No projects match.");
    type_into(&mut window, "Search", "workshop");
    click(&mut window, "Open Round spacer");
    wait_until(&mut window, |window| {
        window
            .query_by_label_contains("Reading the shapes")
            .is_none()
    });
    shot(&mut window, "project");
    // Clicking the middle of the view selects the part that's there.
    assert!(window.query_by_label("Exact CAD solid").is_none());
    let middle = window.get_by_label("3D view").rect().center();
    window.drag_at(middle);
    window.run_steps(1);
    window.drop_at(middle);
    window.run_steps(3);
    window.get_by_label("40.0 × 40.0 × 35.0 mm");
    window.get_by_label("Exact CAD solid");
    window.get_by_label("From solid-bounds-cylinder.step");
    shot(&mut window, "selected");
    // Clicking its name again lets it go.
    let row = window.get_by_role_and_label(egui::accesskit::Role::Button, "Solid 1");
    row.click();
    window.run_steps(3);
    assert!(window.query_by_label("Exact CAD solid").is_none());
    click(&mut window, "Back to library");
    type_into(&mut window, "Search", "cube");
    click(&mut window, "Open cube-binary");
    window
        .get_by_role_and_label(egui::accesskit::Role::Button, "cube-binary")
        .click();
    window.run_steps(3);
    window.get_by_label("25.4 × 25.4 × 25.4 mm");
}

#[test]
fn a_file_that_cannot_be_used_is_explained_and_can_be_dismissed() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    // Closing the file window without choosing changes nothing.
    click(&mut window, "Import model");
    window.get_by_label("Your library is empty.");

    // The import may be over before the window draws again. It still has to be reported.
    *picked.lock().unwrap() = Some(repository().join("rust/reference/inputs/refused-sliced.3mf"));
    window.get_by_label("Import model").click();
    window.run_steps(1);
    thread::sleep(Duration::from_secs(3));
    wait_for(&mut window, "refused-sliced.3mf wasn't imported.");
    click(&mut window, "Dismiss");

    *picked.lock().unwrap() = Some(repository().join("rust/reference/inputs/refused-sliced.3mf"));
    click(&mut window, "Import model");
    wait_for(&mut window, "refused-sliced.3mf wasn't imported.");
    click(&mut window, "Dismiss");
    assert!(window.query_by_label_contains("refused-sliced").is_none());

    for (file, reason) in [
        ("README.md", "Studio opens STL, STEP"),
        ("missing.step", "couldn't use a file"),
    ] {
        *picked.lock().unwrap() = Some(repository().join(file));
        click(&mut window, "Import model");
        wait_for(&mut window, reason);
        click(&mut window, "Dismiss");
    }
    window.get_by_label("Your library is empty.");
}

#[test]
fn a_new_project_needs_a_name() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "New project");
    click(&mut window, "Create");
    window.get_by_label("Give the project a name.");
    type_into(&mut window, "Project name", "Garden hook");
    click(&mut window, "Create");
    wait_for(&mut window, "Nothing on this plate yet");
    click(&mut window, "Library");
    window.get_by_label("Garden hook");
}

#[test]
fn a_second_window_says_the_library_is_in_use() {
    let folder = tempfile::tempdir().unwrap();
    let _first = Store::open(folder.path()).unwrap();
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    window.get_by_label(&Error::InUse.to_string());
    assert!(window.query_by_label("Import model").is_none());
}

#[test]
fn each_plate_shows_its_own_objects() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    *picked.lock().unwrap() = Some(repository().join("rust/reference/inputs/bambu-project.3mf"));
    click(&mut window, "Import model");
    wait_for(&mut window, "bambu-project.3mf is in your library.");
    click(&mut window, "Open it");
    wait_until(&mut window, |window| {
        window
            .query_by_label_contains("Reading the shapes")
            .is_none()
    });
    window.get_by_label("3 objects");
    window.get_by_label("Logo");
    shot(&mut window, "plate-1");
    click(&mut window, "Shade");
    window.get_by_label("PETG");
    // A choice on one plate doesn't carry over to the next.
    click(&mut window, "Unassigned");
    window.get_by_label("2 objects");
    assert!(window.query_by_label("Logo").is_none() && window.query_by_label("PETG").is_none());
    click(&mut window, "Body");
    window.get_by_label("Red PLA Basic");
    shot(&mut window, "plate-3");
}
