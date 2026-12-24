//! The real program with its real window. The other window tests don't start it, so they can't tell
//! whether it opens.

use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use studio_reference::repository;

const PROGRAM: &str = env!("CARGO_BIN_EXE_vocs-3d-studio");

fn wait(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < deadline, "{what} within 60 seconds");
        sleep(Duration::from_millis(50));
    }
}

/// Ends the program when the test does.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_real_window_opens_and_draws() {
    let app = Command::new(PROGRAM)
        .arg("--check-window")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut app = Running(app.expect("the app should start"));
    wait("the window didn't draw", || {
        app.0.try_wait().unwrap().is_some()
    });
    let said = |pipe: Option<&mut dyn std::io::Read>| {
        let mut text = String::new();
        pipe.unwrap().read_to_string(&mut text).unwrap();
        text
    };
    let status = app.0.wait().unwrap();
    let problems = said(app.0.stderr.as_mut().map(|pipe| pipe as _));
    assert!(status.success(), "{problems}");
    let shown = said(app.0.stdout.as_mut().map(|pipe| pipe as _));
    assert_eq!(shown.trim(), "window drew");
}

/// Whether a library has a file with this content.
fn has(library: &Path, content: &[u8]) -> bool {
    let inside = |folder: &Path| -> Vec<_> {
        let all = fs::read_dir(folder).into_iter().flatten().flatten();
        all.map(|entry| entry.path()).collect()
    };
    let files = inside(&library.join("assets"));
    let mut files = files.iter().flat_map(|folder| inside(folder));
    files.any(|file| fs::read(file).is_ok_and(|found| found == content))
}

/// The system starts the program once for every file that somebody opens.
#[test]
fn files_go_to_the_studio_that_is_open() {
    let library = tempfile::tempdir().unwrap();
    let start = |name: &str| {
        let folder = repository().join("rust/reference/inputs");
        let app = Command::new(PROGRAM)
            // Not the whole path, as somebody would type it.
            .arg(name)
            .current_dir(folder)
            .env("STUDIO_DATA_FOLDER", library.path())
            .spawn();
        Running(app.unwrap())
    };
    let content = |name: &str| {
        let inputs = repository().join("rust/reference/inputs");
        fs::read(inputs.join(name)).unwrap()
    };
    let mut first = start("window.step");
    // Both start at the same moment. Only one of them gets the library.
    let mut second = start("cube.glb");
    let done = |app: &mut Running| app.0.try_wait().unwrap();
    let mut ended = None;
    wait("neither gave way", || {
        ended = done(&mut first).or_else(|| done(&mut second));
        ended.is_some()
    });
    assert!(ended.unwrap().success());
    for name in ["window.step", "cube.glb"] {
        let content = content(name);
        wait(&format!("{name} wasn't opened"), || {
            has(library.path(), &content)
        });
    }
    let mut third = start("textured.glb");
    wait("the third stays", || done(&mut third).is_some());
    assert!(done(&mut third).unwrap().success());
    let content = content("textured.glb");
    wait("textured.glb wasn't opened", || {
        has(library.path(), &content)
    });
    let open = [first, second].iter_mut().filter_map(done).count();
    assert_eq!(open, 1, "one of them stays open");
}
