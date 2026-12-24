//! A window to test with, and what a person would do in it.
#![allow(dead_code, reason = "each test program uses only some of these")]

use eframe::egui::{self, accesskit::Role};
use egui_kittest::{
    Harness, Node,
    kittest::{NodeT as _, Queryable as _},
};
use std::{
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};
use studio_app::{Choose, Engine, Inbox, Outside, StudioApp, Wake};
use studio_core::Store;
use studio_ops::Places;
use studio_reference::repository;
use studio_slicer::{SLICE, SliceRequest, made_up_slice, queue_slice, save_slice};
use studio_worker::{Limits, Worker};

/// Windows' own software renderer crashes when several windows draw at once, so the tests take
/// turns.
static TURN: Mutex<()> = Mutex::new(());

pub struct Window {
    pub harness: Harness<'static, StudioApp>,
    /// For what's opened from outside.
    pub inbox: Inbox,
    /// The messages that the system would have shown.
    pub told: Told,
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

/// For tests that never go to the web.
pub struct NoWeb;

impl studio_providers::web::Web for NoWeb {
    fn ask(
        &self,
        request: &studio_providers::web::Request<'_>,
        _: &mut dyn std::io::Write,
    ) -> Result<Option<u32>, studio_providers::web::Problem> {
        panic!("this test goes to {}", request.url)
    }
}

pub type Told = Arc<Mutex<Vec<String>>>;

/// The file the user will pick next. For saving it can be a folder. Then the user goes along with
/// the suggested name.
pub type Picked = Arc<Mutex<Option<PathBuf>>>;

pub fn open(folder: &Path) -> (Window, Picked) {
    // Most tests don't slice, and this computer may have the slicer or not.
    open_often(folder, |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        Engine::start(store, worker, Some(nowhere), wake)
    })
}

/// The same, with an engine made by the test.
pub fn open_with(
    folder: &Path,
    start: impl FnOnce(Store, Worker, Wake) -> Result<Engine, studio_core::Error> + 'static,
) -> (Window, Picked) {
    let mut start = Some(start);
    open_often(folder, move |store, worker, wake| {
        let start = start.take().expect("this test opens its library once");
        start(store, worker, wake)
    })
}

/// The same, for a library that's closed and opened again in between.
pub fn open_often(
    folder: &Path,
    start: impl FnMut(Store, Worker, Wake) -> Result<Engine, studio_core::Error> + 'static,
) -> (Window, Picked) {
    open_somewhere(Places::fixed(folder.to_owned()), start)
}

/// The same, for a library that isn't always in the same place.
pub fn open_somewhere(
    places: Places,
    mut start: impl FnMut(Store, Worker, Wake) -> Result<Engine, studio_core::Error> + 'static,
) -> (Window, Picked) {
    let (picked, inbox) = (Picked::default(), Inbox::default());
    let (choice, own_inbox) = (picked.clone(), inbox.clone());
    let told = Told::default();
    let own_told = told.clone();
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let harness = Harness::builder()
        .with_size([1280.0, 800.0])
        .wgpu()
        .build_eframe(move |context| {
            let egui = context.egui_ctx.clone();
            let engine = move |folder: &Path| {
                let worker = Worker {
                    program: env!("CARGO_BIN_EXE_vocs-3d-studio").into(),
                    limits: Limits::default(),
                };
                let egui = egui.clone();
                let wake = Arc::new(move || egui.request_repaint());
                Store::open(folder).and_then(|store| start(store, worker, wake))
            };
            let choose = Box::new(move |kind| {
                let path = choice.lock().unwrap().take()?;
                match kind {
                    Choose::Save { name, .. } if path.is_dir() => Some(path.join(name)),
                    _ => Some(path),
                }
            });
            let outside = Outside {
                choose_file: choose,
                tell: Box::new(move |title, text| {
                    told.lock().unwrap().push(format!("{title}: {text}"));
                }),
                inbox,
            };
            StudioApp::new(context, places, Box::new(engine), outside)
        });
    let window = Window {
        harness,
        inbox: own_inbox,
        told: own_told,
        _turn: turn,
    };
    (window, picked)
}

/// Draws until this text shows up. Imports run in the background, so they take a moment.
pub fn wait_for(window: &mut Window, text: &str) {
    wait_until(window, |window| {
        window.query_by_label_contains(text).is_some()
    });
}

pub fn wait_until(window: &mut Window, ready: impl Fn(&Window) -> bool) {
    let started = Instant::now();
    loop {
        window.run_steps(2);
        if ready(window) {
            return;
        }
        // A busy computer can take a while.
        if started.elapsed() > Duration::from_secs(60) {
            let test = thread::current().name().unwrap_or_default().to_owned();
            shot(window, &format!("stuck-{test}"));
            panic!("it never happened");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Opens the slicing card, once everything in it is where it stays. Something that's still moving
/// is easily missed.
pub fn open_slicing(window: &mut Window) {
    let gone = |text: &'static str| {
        move |window: &Window| window.query_all_by_label_contains(text).next().is_none()
    };
    wait_until(window, gone("Reading the shapes"));
    click(window, "Slice");
    wait_until(window, gone("Looking for Bambu Studio"));
    window.run_steps(2);
}

fn find<'a>(window: &'a Window, role: Option<Role>, label: &'a str) -> Node<'a> {
    match role {
        Some(role) => window.get_by_role_and_label(role, label),
        None => window.get_by_label(label),
    }
}

/// Scrolls until this can be seen, as people do before they click something. The page moves there by
/// itself.
pub fn see(window: &mut Window, role: Option<Role>, label: &str) {
    let mut screen = window.ctx.content_rect();
    // Pages end a little above that, and what's further down is hidden.
    screen.max.y -= 18.0;
    if !screen.contains_rect(find(window, role, label).rect()) {
        find(window, role, label).scroll_to_me();
        window.run_steps(12);
    }
    // A question in the middle of the window moves one frame after it got longer. A click before
    // that would miss.
    for _ in 0..10 {
        let before = find(window, role, label).rect();
        window.run_steps(1);
        if find(window, role, label).rect() == before {
            break;
        }
    }
}

pub fn click(window: &mut Window, label: &str) {
    see(window, None, label);
    window.get_by_label(label).click();
    window.run_steps(4);
}

pub fn type_into(window: &mut Window, label: &str, text: &str) {
    // Codes have a box of their own kind, which hides them.
    let secret = window.query_by_role_and_label(Role::PasswordInput, label);
    let role = secret.map_or(Role::TextInput, |_| Role::PasswordInput);
    see(window, Some(role), label);
    window.get_by_role_and_label(role, label).focus();
    window.run_steps(2);
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(1);
    window.get_by_role_and_label(role, label).type_text(text);
    window.run_steps(3);
}

/// Number boxes have a fixed width, so a long name next to one could end up under it.
fn nothing_is_covered(window: &Window, name: &str) {
    for number in window.query_all_by_role(Role::SpinButton) {
        for label in window.query_all_by_role(Role::Label) {
            let covered = number.rect().intersect(label.rect());
            assert!(
                covered.width() < 1.0 || covered.height() < 1.0,
                "{name}: a number is on top of {:?}",
                label.value()
            );
        }
    }
}

/// Set STUDIO_SHOTS to a folder to look at the screens.
pub fn shot(window: &mut Window, name: &str) {
    nothing_is_covered(window, name);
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

/// Opens a project made from one of the recorded models.
pub fn with_model(name: &str) -> (tempfile::TempDir, Window, Picked) {
    with_file(&repository().join("rust/reference/inputs").join(name))
}

/// Opens a project made from this model.
pub fn with_file(path: &Path) -> (tempfile::TempDir, Window, Picked) {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    import(&mut window, &picked, path);
    (folder, window, picked)
}

/// Imports this model as a new project, and opens that.
pub fn import(window: &mut Window, picked: &Picked, path: &Path) {
    let name = path.file_name().unwrap().to_str().unwrap();
    window.run_steps(3);
    *picked.lock().unwrap() = Some(path.to_owned());
    click(window, "Import model");
    if name.ends_with(".stl") {
        click(window, "Import");
    }
    wait_for(window, &format!("{name} is in your library."));
    click(window, "Open it");
    wait_until(window, |window| {
        window
            .query_by_label_contains("Reading the shapes")
            .is_none()
    });
}

pub fn press(window: &mut Window, label: &str) {
    see(window, Some(Role::Button), label);
    window.get_by_role_and_label(Role::Button, label).click();
    window.run_steps(4);
}

/// Opens the settings, once everything there is where it stays. Something that moves just when it's
/// clicked is missed.
pub fn open_settings(window: &mut Window) {
    click(window, "Settings");
    wait_until(window, |window| !says(window, "Looking for Bambu Studio"));
}

/// For when several things have the same name.
pub fn press_last(window: &mut Window, label: &str) {
    let found = window.get_all_by_role_and_label(Role::Button, label);
    found.last().unwrap().click();
    window.run_steps(4);
}

/// Whether this one of several choices is picked.
pub fn is_on(window: &Window, label: &str) -> bool {
    let choice = window.get_by_role_and_label(Role::RadioButton, label);
    choice.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// Types into one of the number boxes, as after a double click on it.
pub fn set_number(window: &mut Window, label: &str, value: &str) {
    let find = |window: &Window| window.get_by_role_and_label(Role::SpinButton, label).rect();
    // Long forms scroll.
    window
        .get_by_role_and_label(Role::SpinButton, label)
        .scroll_to_me();
    window.run_steps(3);
    let at = find(window).center();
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

/// Slices the first plate of the only project, without a slicer: ten layers of a block and of a
/// frame, whatever is on the plate.
pub fn slice_plate(store: &Store) {
    let project = store.projects().unwrap().remove(0);
    let request = SliceRequest {
        project: project.id.0,
        revision: project.current_revision,
        plate: "1".to_owned(),
        profile: "made-up-pla".to_owned(),
        hash: String::new(),
        accepted: false,
        name: format!("Plate 1 of {}", project.title),
    };
    queue_slice(store, &request).unwrap();
    let job = store
        .run_next_job(SLICE, |_| made_up_slice(store), save_slice)
        .unwrap()
        .unwrap();
    assert_eq!(job.error, None);
}

pub fn saved(folder: &Path) -> (i64, studio_scene::Scene<i64>) {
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

pub fn hold(window: &mut Window, at: egui::Pos2, pressed: bool) {
    window.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    });
    window.run_steps(2);
}

/// The middle of the 3D view.
pub fn middle(window: &Window) -> egui::Pos2 {
    window.get_by_label("3D view").rect().center()
}

pub fn click_at(window: &mut Window, at: egui::Pos2) {
    window.event(egui::Event::PointerMoved(at));
    window.run_steps(1);
    window.drag_at(at);
    window.run_steps(1);
    window.drop_at(at);
    window.run_steps(3);
}

/// Once or more often.
pub fn says(window: &Window, text: &str) -> bool {
    window.query_all_by_label_contains(text).next().is_some()
}

pub fn wait_until_it_says(window: &mut Window, text: &str) {
    wait_until(window, |window| says(window, text));
}

/// Clicks something that may be further down.
pub fn click_there(window: &mut Window, label: &str) {
    window.get_by_label(label).scroll_to_me();
    window.run_steps(8);
    click(window, label);
}

/// Picks one of several choices.
pub fn pick(window: &mut Window, label: &str) {
    see(window, Some(Role::RadioButton), label);
    window
        .get_by_role_and_label(Role::RadioButton, label)
        .click();
    window.run_steps(4);
}

pub fn can_click(window: &Window, label: &str) -> bool {
    let button = window.get_by_role_and_label(Role::Button, label);
    !button.accesskit_node().is_disabled()
}

/// The user goes to another program, or comes back.
pub fn look_away(window: &mut Window, away: bool) {
    let viewports = &mut window.input_mut().viewports;
    viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(!away);
    window.run_steps(2);
}

/// The messages since the last time.
pub fn told(window: &Window) -> Vec<String> {
    std::mem::take(&mut window.told.lock().unwrap())
}

/// Waits for a message, and gives back all there are. It can come a moment after what it's about is on
/// the screen.
pub fn wait_until_told(window: &mut Window) -> Vec<String> {
    wait_until(window, |window| !window.told.lock().unwrap().is_empty());
    told(window)
}

/// Draws once, and gives back what the app wants the system to do with the window.
pub fn step(window: &mut Window) -> Vec<egui::ViewportCommand> {
    window.run_steps(1);
    let output = &window.output().viewport_output[&egui::ViewportId::ROOT];
    output.commands.clone()
}

/// What the system does when somebody closes the window.
pub fn close(window: &mut Window, minimized: bool) -> Vec<egui::ViewportCommand> {
    let viewports = &mut window.input_mut().viewports;
    let info = viewports.entry(egui::ViewportId::ROOT).or_default();
    info.events.push(egui::ViewportEvent::Close);
    info.minimized = Some(minimized);
    let commands = step(window);
    let viewports = &mut window.input_mut().viewports;
    let info = viewports.entry(egui::ViewportId::ROOT).or_default();
    info.minimized = Some(false);
    window.run_steps(2);
    commands
}
