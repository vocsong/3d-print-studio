//! What projects look like in the library.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;
use studio_core::{ProjectId, Store};
use studio_reference::repository;

/// How many different colours there are above the title of this project, where its picture is.
fn colours(window: &mut Window, title: &str) -> usize {
    let title = window.get_by_label(title).rect();
    let image = window.render().unwrap();
    let (left, top) = (title.left() as u32, title.top() as u32);
    let mut found = std::collections::BTreeSet::new();
    for y in top.saturating_sub(110)..top - 10 {
        for x in left + 10..left + 210 {
            found.insert(image.get_pixel(x, y).0);
        }
    }
    found.len()
}

#[test]
fn projects_show_what_they_look_like() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    let model = |name: &str| repository().join("rust/reference/inputs").join(name);
    for name in ["textured.glb", "window.step", "two-cubes.stl"] {
        import(&mut window, &picked, &model(name));
        click(&mut window, "Library");
    }
    click(&mut window, "New project");
    type_into(&mut window, "Project name", "Nothing yet");
    click(&mut window, "Create");
    click(&mut window, "Library");
    for title in ["textured", "window", "two-cubes"] {
        let started = std::time::Instant::now();
        while colours(&mut window, title) < 8 {
            assert!(started.elapsed().as_secs() < 60, "{title} has no picture");
            window.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    window.run_steps(5);
    assert_eq!(colours(&mut window, "Nothing yet"), 1);
    shot(&mut window, "library-pictures");

    // They're kept, and a change makes a new one.
    drop(window);
    let pictures = || {
        let store = Store::open(folder.path()).unwrap();
        let all = (1..=4).map(|id| store.picture(ProjectId(id)).unwrap().unwrap());
        all.collect::<Vec<_>>()
    };
    let before = pictures();
    let versions: Vec<_> = before.iter().map(|picture| picture.revision).collect();
    assert_eq!(versions, [1; 4]);
    let there: Vec<_> = before
        .iter()
        .map(|picture| picture.file.is_some())
        .collect();
    assert_eq!(there, [true, true, true, false]);

    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "Open two-cubes");
    wait_until(&mut window, |window| !says(window, "Reading the shapes"));
    window.key_combination_modifiers(eframe::egui::Modifiers::COMMAND, &[eframe::egui::Key::A]);
    window.run_steps(3);
    click(&mut window, "Copy");
    wait_until(&mut window, |window| says(window, "Version 2"));
    click(&mut window, "Library");
    let changed = || {
        let copy = tempfile::tempdir().unwrap();
        for name in ["studio.sqlite3", "studio.sqlite3-wal"] {
            let _ = std::fs::copy(folder.path().join(name), copy.path().join(name));
        }
        let store = Store::open(copy.path()).unwrap();
        store.picture(ProjectId(3)).unwrap().unwrap()
    };
    wait_until(&mut window, |_| changed().revision == 2);
    assert_ne!(changed().file, before[2].file);
    drop(window);
    assert_eq!(pictures()[..2], before[..2]);
}
