//! Deleting: projects by way of the bin, and files that nobody needs.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;
use serde_json::json;
use std::{fs, path::Path};
use studio_core::{ProjectId, Store};
use studio_scene::Scene;

/// A library with these empty projects, the last one on top.
fn projects(folder: &Path, titles: &[&str]) {
    let store = Store::open(folder).unwrap();
    let blank = json!(Scene::<i64>::blank());
    for title in titles {
        store
            .save(|c| c.create_project(title, &blank, &json!({"operation": "create"})))
            .unwrap();
    }
}

fn put_in_bin(window: &mut Window, title: &str) {
    click(window, &format!("Details of {title}"));
    click(window, "Put it in the bin");
    window.get_by_label(&format!("{title} is in the bin."));
}

fn is_there(window: &Window, label: &str) -> bool {
    window.query_by_label(label).is_some()
}

#[test]
fn a_project_goes_to_the_bin_and_back_or_for_good() {
    let folder = tempfile::tempdir().unwrap();
    projects(folder.path(), &["Lamp", "Shelf", "Owl"]);
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    assert!(!says(&window, "Bin ("));
    click(&mut window, "Details of Lamp");
    shot(&mut window, "bin-details");
    click(&mut window, "Put it in the bin");
    // It can come back at once.
    window.get_by_label("Lamp is in the bin.");
    assert!(!is_there(&window, "Open Lamp"));
    shot(&mut window, "bin-just-now");
    click(&mut window, "Put it back");
    window.get_by_label("Open Lamp");
    assert!(!says(&window, "is in the bin.") && !says(&window, "Bin ("));

    for title in ["Shelf", "Lamp"] {
        put_in_bin(&mut window, title);
    }
    click(&mut window, "Bin (2)");
    // What was put there last is on top.
    let top = |text: &str| window.get_by_label(text).rect().top();
    assert!(top("Put Lamp back") < top("Put Shelf back"));
    assert!(says(&window, "Put here just now") && !is_there(&window, "Open Owl"));
    shot(&mut window, "bin");
    click(&mut window, "Put Shelf back");
    assert!(!says(&window, "Shelf"));

    click(&mut window, "Delete Lamp");
    window.get_by_label("Delete Lamp for good?");
    shot(&mut window, "bin-for-good");
    click(&mut window, "Not now");
    window.get_by_label("Put Lamp back");
    click(&mut window, "Delete Lamp");
    click(&mut window, "Delete it for good");
    wait_until_it_says(&mut window, "1 project is gone.");
    window.get_by_label("The bin is empty.");
    assert!(!can_click(&window, "Empty the bin…"));
    // The sidebar leads to the projects from here too.
    click(&mut window, "Library");
    assert!(is_there(&window, "Open Shelf") && is_there(&window, "Open Owl"));
    assert!(!says(&window, "Lamp") && !says(&window, "Bin ("));
    drop(window);
    let store = Store::open(folder.path()).unwrap();
    assert_eq!(store.projects().unwrap().len(), 2);
    assert!(store.project(ProjectId(1)).is_err());
}

#[test]
fn the_bin_can_be_emptied() {
    let folder = tempfile::tempdir().unwrap();
    projects(folder.path(), &["Lamp", "Shelf"]);
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    for title in ["Shelf", "Lamp"] {
        put_in_bin(&mut window, title);
    }
    click(&mut window, "Bin (2)");
    click(&mut window, "Empty the bin…");
    window.get_by_label("Delete 2 projects for good?");
    click(&mut window, "Delete them for good");
    wait_until_it_says(&mut window, "2 projects are gone.");
    click(&mut window, "Back to library");
    window.get_by_label("Your library is empty.");
}

/// What was sliced goes with its project, and what was printed stays.
#[test]
fn the_history_still_leads_to_a_project_in_the_bin() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    window.run_steps(2);
    drop(window);
    slice_plate(&Store::open(folder.path()).unwrap());
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    put_in_bin(&mut window, "cube-binary");
    window.get_by_label("Your library is empty.");
    click(&mut window, "History");
    click(&mut window, "Open it: cube-binary.stl");
    window.get_by_label("This project is in the bin.");
    shot(&mut window, "bin-opened");
    click(&mut window, "Put it back");
    assert!(!says(&window, "is in the bin."));
    click(&mut window, "Library");
    put_in_bin(&mut window, "cube-binary");
    click(&mut window, "Bin (1)");
    click(&mut window, "Delete cube-binary");
    click(&mut window, "Delete it for good");
    wait_until_it_says(&mut window, "1 project is gone. That made ");
    click(&mut window, "History");
    window.get_by_label("Nothing yet.");
    drop(window);
    let store = Store::open(folder.path()).unwrap();
    assert!(store.files().unwrap().is_empty());
}

#[test]
fn a_print_file_can_be_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("Lamp.gcode");
    fs::write(&path, "G28\n").unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "History");
    click(&mut window, "Print files");
    *picked.lock().unwrap() = Some(path.clone());
    click(&mut window, "Keep a file");
    wait_for(&mut window, "4 bytes, kept just now");
    click(&mut window, "Delete it: Lamp.gcode");
    window.get_by_label("Delete Lamp.gcode for good?");
    shot(&mut window, "print-files-delete");
    click(&mut window, "Not now");
    window.get_by_label("Lamp.gcode");
    click(&mut window, "Delete it: Lamp.gcode");
    click(&mut window, "Delete it for good");
    wait_until(&mut window, |window| !says(window, "Lamp.gcode"));
    drop(window);
    let store = Store::open(folder.path()).unwrap();
    assert!(store.files().unwrap().is_empty() && path.exists());
}

#[test]
fn files_that_were_sliced_long_ago_can_be_deleted() {
    let (folder, window, _) = with_model("cube-binary.stl");
    drop(window);
    slice_plate(&Store::open(folder.path()).unwrap());
    let settings = || {
        let (mut window, _) = open(folder.path());
        window.run_steps(3);
        click(&mut window, "Settings");
        wait_until_it_says(&mut window, "Your library");
        // It's counted in the background.
        for _ in 0..20 {
            window.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        window
    };
    assert!(!says(&settings(), "days ago"));
    // Nobody waits a month for a test.
    let database = rusqlite::Connection::open(folder.path().join("studio.sqlite3")).unwrap();
    let old = "UPDATE jobs SET updated_at = '2026-01-02T03:04:05.678Z' WHERE kind = 'slice'";
    assert_eq!(database.execute(old, []).unwrap(), 1);
    drop(database);

    let mut window = settings();
    wait_until_it_says(&mut window, "from more than 30 days ago take ");
    click_there(&mut window, "Delete old files…");
    assert!(says(
        &window,
        "What goes is 1 file from more than 30 days ago"
    ));
    shot(&mut window, "settings-old-work");
    click(&mut window, "Delete the old files");
    wait_until_it_says(&mut window, "That made ");
    wait_until(&mut window, |window| !says(window, "days ago"));
    // The project is still whole, and can be sliced again.
    click(&mut window, "Library");
    click(&mut window, "Open cube-binary");
    open_slicing(&mut window);
    assert!(window.query_by_label("Print it").is_none());
}
