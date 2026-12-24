//! Settings about this computer: where the slicer is, files that nothing uses, and the report.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;
use std::fs;
use studio_app::Engine;
use studio_core::Store;

#[test]
fn a_report_can_be_made_and_saved() {
    let folder = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "New project");
    type_into(&mut window, "Project name", "Grandma's lamp");
    click(&mut window, "Create");
    click(&mut window, "Settings");
    click_there(&mut window, "Make a report");
    wait_until_it_says(&mut window, "What happened lately");
    // The page moves there by itself.
    window.run_steps(20);
    let report = window.get_by_label_contains("What happened lately").rect();
    assert!(report.top() > 0.0 && report.top() < 600.0, "{report:?}");
    shot(&mut window, "settings-report");
    click_there(&mut window, "Copy it");
    assert!(says(&window, "It's copied."));
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click_there(&mut window, "Save it…");
    assert!(says(&window, "It's saved."));
    let file = fs::read_dir(place.path()).unwrap().next().unwrap().unwrap();
    let name = file.file_name().into_string().unwrap();
    assert!(name.starts_with("Vocs 3D Studio report 20") && name.ends_with(".txt"));
    let text = fs::read_to_string(file.path()).unwrap();
    println!("{text}");
    assert!(text.contains("Library    1 project with 1 version,"));
    // The graphics that drew this window.
    let graphics = text.lines().find(|line| line.starts_with("Graphics"));
    assert!(graphics.unwrap().len() > "Graphics   none".len(), "{text}");
    assert!(!text.contains("Grandma"));
}

#[test]
fn files_that_nothing_uses_can_be_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let staged = store.stage(&mut &vec![7; 3_000_000][..], "a.stl", "mesh");
    drop(staged.unwrap());
    drop(store);
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "Settings");
    wait_until_it_says(&mut window, "Nothing uses 1 file of 2.9 MB.");
    click_there(&mut window, "Delete them…");
    assert!(says(&window, "Delete 1 file for good?"));
    shot(&mut window, "settings-unused");
    click(&mut window, "Not now");
    assert!(says(&window, "Nothing uses 1 file"));
    click_there(&mut window, "Delete them…");
    click(&mut window, "Delete them");
    wait_until_it_says(&mut window, "Studio deleted 1 file of 2.9 MB.");
    wait_until(&mut window, |window| !says(window, "Nothing uses"));
}

/// Only Windows can slice so far.
#[cfg(windows)]
#[test]
fn the_slicer_can_be_somewhere_else() {
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let start = |folder: &std::path::Path| {
        open_with(folder, |store, worker, wake| {
            Engine::start(store, worker, None, wake)
        })
    };
    let (mut window, picked) = start(folder.path());
    window.run_steps(3);
    click(&mut window, "Settings");
    // It may be on this computer or not.
    let looked = |window: &Window| !says(window, "Looking for Bambu Studio");
    wait_until(&mut window, looked);
    assert!(window.query_by_label("Use the usual place").is_none());
    let name = elsewhere.path().file_name().unwrap().to_str().unwrap();
    *picked.lock().unwrap() = Some(elsewhere.path().to_owned());
    click_there(&mut window, "Choose its folder…");
    wait_until(&mut window, looked);
    wait_until_it_says(&mut window, name);
    shot(&mut window, "settings-slicer");
    // It's remembered.
    drop(window);
    let (mut window, _) = start(folder.path());
    window.run_steps(3);
    click(&mut window, "Settings");
    wait_until_it_says(&mut window, name);
    click_there(&mut window, "Use the usual place");
    wait_until(&mut window, |window| looked(window) && !says(window, name));
    assert!(window.query_by_label("Use the usual place").is_none());
    drop(window);

    // Whoever starts Studio can say where it is. That comes first.
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "Settings");
    wait_until(&mut window, looked);
    assert!(says(&window, "STUDIO_SLICER_FOLDER says where it is"));
    assert!(window.query_by_label("Choose its folder…").is_none());
}
