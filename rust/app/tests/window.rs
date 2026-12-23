use eframe::egui::{self, accesskit::Role};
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
use studio_reference::repository;
use studio_worker::{Limits, Worker};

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
        if started.elapsed() > Duration::from_secs(20) {
            shot(window, "stuck");
            panic!("it never happened");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn click(window: &mut Window, label: &str) {
    window.get_by_label(label).click();
    window.run_steps(4);
}

fn type_into(window: &mut Window, label: &str, text: &str) {
    let find = |window: &Window| window.get_by_role_and_label(Role::TextInput, label).focus();
    find(window);
    window.run_steps(2);
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(1);
    window
        .get_by_role_and_label(Role::TextInput, label)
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
    let row = window.get_by_role_and_label(Role::Button, "Solid 1");
    row.click();
    window.run_steps(3);
    assert!(window.query_by_label("Exact CAD solid").is_none());
    click(&mut window, "Back to library");
    type_into(&mut window, "Search", "cube");
    click(&mut window, "Open cube-binary");
    window
        .get_by_role_and_label(Role::Button, "cube-binary")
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

/// The test window panics if it can't draw a letter. The app would show an empty box.
#[test]
fn names_can_be_in_any_language() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    // Some Windows servers come without East Asian fonts.
    let eastern = !cfg!(windows) || Path::new(r"C:\Windows\Fonts\msyh.ttc").exists();
    let names = ["Łódź für Ελλάδα и мир", "مزهرية", "אגרטל", "Vase 🏺"];
    let eastern = ["花瓶支架", "花びん", "꽃병"]
        .into_iter()
        .filter(|_| eastern);
    for name in names.into_iter().chain(eastern) {
        click(&mut window, "New project");
        type_into(&mut window, "Project name", name);
        click(&mut window, "Create");
        click(&mut window, "Library");
        window.get_by_label(name);
    }
    shot(&mut window, "languages");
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

/// Opens a project made from one of the recorded models.
fn with_model(name: &str) -> (tempfile::TempDir, Window, Picked) {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    *picked.lock().unwrap() = Some(repository().join("rust/reference/inputs").join(name));
    click(&mut window, "Import model");
    if name.ends_with(".stl") {
        click(&mut window, "Import");
    }
    wait_for(&mut window, &format!("{name} is in your library."));
    click(&mut window, "Open it");
    wait_until(&mut window, |window| {
        window
            .query_by_label_contains("Reading the shapes")
            .is_none()
    });
    (folder, window, picked)
}

fn press(window: &mut Window, label: &str) {
    window.get_by_role_and_label(Role::Button, label).click();
    window.run_steps(4);
}

/// For when several things have the same name.
fn press_last(window: &mut Window, label: &str) {
    let found = window.get_all_by_role_and_label(Role::Button, label);
    found.last().unwrap().click();
    window.run_steps(4);
}

/// Types into one of the number boxes, as after a double click on it.
fn set_number(window: &mut Window, label: &str, value: &str) {
    let find = |window: &Window| {
        window
            .get_by_role_and_label(Role::SpinButton, label)
            .rect()
            .center()
    };
    let at = find(window);
    window.drag_at(at);
    window.run_steps(1);
    window.drop_at(at);
    window.run_steps(2);
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(1);
    window.event(egui::Event::Text(value.to_owned()));
    window.run_steps(1);
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
}

fn saved(folder: &Path) -> (i64, studio_scene::Scene<i64>) {
    // The window has the library open, so this looks at a copy.
    let copy = tempfile::tempdir().unwrap();
    for name in ["studio.sqlite3", "studio.sqlite3-wal"] {
        let from = folder.join(name);
        if from.exists() {
            std::fs::copy(from, copy.path().join(name)).unwrap();
        }
    }
    let store = Store::open(copy.path()).unwrap();
    let project = store.projects().unwrap().remove(0);
    let scene = store
        .revision(project.id, project.current_revision)
        .unwrap()
        .scene;
    (
        project.current_revision,
        serde_json::from_value(scene).unwrap(),
    )
}

#[test]
fn parts_are_moved_resized_copied_and_undone() {
    let (folder, mut window, picked) = with_model("cube-binary.stl");
    // The cube is 1 mm wide and starts at the corner of the bed.
    press(&mut window, "cube-binary");
    set_number(&mut window, "Position X", "100");
    let (version, scene) = saved(folder.path());
    let object = &scene.objects[0];
    assert_eq!(version, 2);
    assert_eq!((object.bounds.min[0], object.bounds.max[0]), (99.5, 100.5));

    // All sides grow together, from where it stands.
    set_number(&mut window, "Size Z", "20");
    let (_, scene) = saved(folder.path());
    let near = |found: [f64; 3], expected: [f64; 3]| {
        let close = found
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-9);
        assert!(close, "{found:?} isn't {expected:?}");
    };
    near(scene.objects[0].bounds.size(), [20.0; 3]);
    near(scene.objects[0].bounds.min, [90.0, -9.5, 0.0]);
    click(&mut window, "Keep the proportions");
    set_number(&mut window, "Size X", "40");
    near(
        saved(folder.path()).1.objects[0].bounds.size(),
        [40.0, 20.0, 20.0],
    );
    click(&mut window, "Turn 90° around Y");
    let turned = saved(folder.path()).1.objects[0].bounds;
    near(turned.size(), [20.0, 20.0, 40.0]);
    assert!(turned.min[2].abs() < 1e-9, "it's still on the bed");

    click(&mut window, "Copy");
    window.get_by_label("2 objects");
    window.get_by_label("cube-binary copy");
    // The copy is picked now, so this only deletes that.
    window.key_press(egui::Key::Delete);
    window.run_steps(4);
    window.get_by_label("1 object");
    click(&mut window, "Undo");
    window.get_by_label("2 objects");
    click(&mut window, "Redo");
    window.get_by_label("1 object");
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::Z]);
    window.run_steps(4);
    window.get_by_label("2 objects");
    shot(&mut window, "edited");

    // Undo still works after a restart.
    drop(window);
    let (mut window, picked_later) = open(folder.path());
    drop(picked);
    window.run_steps(3);
    click(&mut window, "Open cube-binary");
    click(&mut window, "Undo");
    window.get_by_label("1 object");
    click(&mut window, "Versions");
    window.get_by_label("Turned an object");
    shot(&mut window, "versions");
    click(&mut window, "Go back to version 1");
    near(saved(folder.path()).1.objects[0].bounds.max, [1.0; 3]);

    *picked_later.lock().unwrap() =
        Some(repository().join("tests/fixtures/solid-bounds-cylinder.step"));
    click(&mut window, "Import here");
    wait_for(&mut window, "2 objects");
    window.get_by_label("Solid 1");
    window.get_by_label("From solid-bounds-cylinder.step");
}

#[test]
fn a_part_can_be_dragged_and_plates_keep_things_apart() {
    let (folder, mut window, _) = with_model("overlapping-parts.3mf");
    let before = saved(folder.path()).1;
    click(&mut window, "From above");
    // The lone cube is on the right. Its middle is easy to find from above.
    let view = window.get_by_label("3D view").rect();
    press_last(&mut window, "Object 1");
    let start = saved(folder.path()).0;
    let at = view.right_center() - egui::vec2(view.width() * 0.17, 0.0);
    let events = [
        egui::Event::PointerMoved(at),
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerMoved(at + egui::vec2(0.0, 40.0)),
        egui::Event::PointerButton {
            pos: at + egui::vec2(0.0, 40.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    for event in events {
        window.event(event);
        window.run_steps(2);
    }
    shot(&mut window, "dragged");
    let (version, scene) = saved(folder.path());
    assert_eq!(version, start + 1);
    let moved = |position: usize| {
        let (a, b) = (
            before.objects[position].bounds.min,
            scene.objects[position].bounds.min,
        );
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
    };
    assert_eq!((moved(0), moved(1)), ([0.0; 3], [0.0; 3]));
    // Down on the screen is towards the front of the bed.
    let [x, y, z] = moved(2);
    assert!(x.abs() < 0.5 && y < -5.0 && z == 0.0, "{:?}", moved(2));

    click(&mut window, "Add plate");
    window.get_by_label("No objects");
    click(&mut window, "Rename plate");
    type_into(&mut window, "Plate name", "Spares");
    click(&mut window, "Rename");
    window.get_by_label("Spares");
    click(&mut window, "Plate 1");
    press_last(&mut window, "Object 1");
    click(&mut window, "Move to plate");
    // The menu's entry comes after the tab with the same name.
    window.get_all_by_label("Spares").last().unwrap().click();
    window.run_steps(4);
    window.get_by_label("2 objects");
    click(&mut window, "Spares");
    window.get_by_label("1 object");
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.plates[1].name.as_deref(), Some("Spares"));
    assert_eq!(scene.plates[1].objects.len(), 1);
}

fn hold(window: &mut Window, at: egui::Pos2, pressed: bool) {
    window.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    });
    window.run_steps(2);
}

#[test]
fn a_number_dragged_too_far_leaves_nothing_half_done() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    let size = window.get_by_role_and_label(Role::SpinButton, "Size X");
    let at = size.rect().center();
    window.event(egui::Event::PointerMoved(at));
    window.run_steps(1);
    hold(&mut window, at, true);
    for away in [30.0, 60.0, -4000.0] {
        window.event(egui::Event::PointerMoved(at + egui::vec2(away, 0.0)));
        window.run_steps(2);
        assert_eq!(
            saved(folder.path()).0,
            1,
            "nothing is saved while it's held"
        );
    }
    hold(&mut window, at - egui::vec2(4000.0, 0.0), false);
    // As small as it goes, and saved.
    let (version, scene) = saved(folder.path());
    assert_eq!(version, 2);
    assert!((scene.objects[0].bounds.size()[0] - 0.001).abs() < 1e-9);
    // Typing the number that's already there isn't a change.
    set_number(&mut window, "Position Y", "0.5");
    assert_eq!(saved(folder.path()).0, 2);
    // The keyboard works again right away.
    window.event(egui::Event::PointerMoved(egui::pos2(600.0, 90.0)));
    window.run_steps(2);
    window.key_press(egui::Key::Delete);
    window.run_steps(4);
    window.get_by_label("No objects");
}

#[test]
fn a_number_dragged_back_to_where_it_was_changes_nothing() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    set_number(&mut window, "Position Z", "5");
    let there_and_back = |window: &mut Window, label: &str| {
        let at = window.get_by_role_and_label(Role::SpinButton, label);
        let at = at.rect().center();
        window.event(egui::Event::PointerMoved(at));
        window.run_steps(1);
        hold(window, at, true);
        for away in [30.0, 60.0, 0.0] {
            window.event(egui::Event::PointerMoved(at + egui::vec2(away, 0.0)));
            window.run_steps(2);
            // Not even the keyboard changes a part while it's held.
            window.key_press(egui::Key::Delete);
            window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::Z]);
            window.run_steps(2);
        }
        hold(window, at, false);
    };
    // Dragging snaps to round numbers, so these start at one.
    for label in ["Size X", "Position Z", "Turn X"] {
        there_and_back(&mut window, label);
        let (version, scene) = saved(folder.path());
        assert_eq!(version, 2, "{label}");
        // It isn't put down on the bed either.
        assert_eq!(scene.objects[0].bounds.min[2], 5.0, "{label}");
    }
    // The smallest step a box can show is a change, however large the number.
    set_number(&mut window, "Position Z", "500");
    set_number(&mut window, "Position Z", "500.001");
    let (version, scene) = saved(folder.path());
    assert_eq!((version, scene.objects[0].bounds.min[2]), (4, 500.001));
    // The boxes show three decimals, but take more.
    set_number(&mut window, "Size X", "0.001");
    set_number(&mut window, "Size X", "0.0014");
    let (version, scene) = saved(folder.path());
    assert_eq!(version, 6);
    assert!((scene.objects[0].bounds.size()[0] - 0.0014).abs() < 1e-9);
    set_number(&mut window, "Size X", "0.001");
    assert_eq!(
        saved(folder.path()).0,
        6,
        "that's what the box already said"
    );
    // So it doesn't sneak in with the next change either.
    click(&mut window, "Keep the proportions");
    set_number(&mut window, "Size Y", "0.5");
    let (version, scene) = saved(folder.path());
    let [x, y, _] = scene.objects[0].bounds.size();
    assert_eq!(version, 7);
    assert!(
        (x - 0.0014).abs() < 1e-9 && (y - 0.5).abs() < 1e-9,
        "{x} {y}"
    );
}

#[test]
fn going_back_never_leaves_another_part_picked() {
    let (_folder, mut window, _) = with_model("cube-binary.stl");
    // A copy, deleted and made again, gets the same number as the first one.
    press(&mut window, "cube-binary");
    click(&mut window, "Copy");
    window.get_by_label("Name");
    click(&mut window, "Undo");
    assert!(window.query_by_label("Name").is_none(), "the copy is gone");
    press(&mut window, "cube-binary");
    click(&mut window, "Copy");
    window.get_by_label("Name");
    // Undoing a move is a step right next door, so the part stays picked.
    set_number(&mut window, "Position X", "50");
    click(&mut window, "Undo");
    window.get_by_label("Name");
    click(&mut window, "Versions");
    click(&mut window, "Go back to version 2");
    window.get_by_label("2 objects");
    assert!(window.query_by_label("Name").is_none(), "nothing is picked");
    // So this deletes nothing.
    window.key_press(egui::Key::Delete);
    window.run_steps(4);
    window.get_by_label("2 objects");
    press(&mut window, "cube-binary copy");
    click(&mut window, "Undo");
    assert!(
        window.query_by_label("Name").is_none(),
        "undoing that is a jump too"
    );
}
