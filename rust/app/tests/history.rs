//! Looking back at what was done, and keeping print files from elsewhere.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;
use serde_json::json;
use std::fs;
use studio_core::Store;
use studio_reference::repository;

fn says(window: &Window, text: &str) -> bool {
    window.query_by_label_contains(text).is_some()
}

#[test]
fn what_was_done_is_listed_with_a_way_back_to_it() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "History");
    window.get_by_label("Nothing yet.");
    drop(window);

    let (folder, mut window, picked) = with_model("cube-binary.stl");
    click(&mut window, "Back to library");
    let broken = folder.path().join("broken.3mf");
    fs::write(&broken, "nothing").unwrap();
    *picked.lock().unwrap() = Some(broken);
    click(&mut window, "Import model");
    wait_for(&mut window, "broken.3mf wasn't imported.");
    drop(window);
    slice_plate(&Store::open(folder.path()).unwrap());

    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "History");
    window.get_by_label("Sliced just now. It takes 1 min and 0.3 g of PLA.");
    window.get_by_label("Imported just now. It's in cube-binary.");
    assert!(says(&window, "It wasn't imported. "));
    window.get_by_label("Tried just now");
    let top = |text: &str| window.get_by_label_contains(text).rect().top();
    let sliced = top("Sliced just now.");
    assert!(sliced < top("It wasn't imported.") && sliced < top("Imported just now."));
    shot(&mut window, "history");

    // And back here from each of them.
    click(&mut window, "See the layers: Plate 1 of cube-binary");
    wait_for(&mut window, "Layer 10 of 10");
    click(&mut window, "Back");
    window.get_by_label("Imported just now. It's in cube-binary.");
    let place = tempfile::tempdir().unwrap();
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click(&mut window, "Save the sliced file: Plate 1 of cube-binary");
    wait_for(&mut window, "Plate 1 of cube-binary.gcode.3mf is saved.");
    click(&mut window, "Open the plate: Plate 1 of cube-binary");
    window.get_by_label("Slice Plate 1");
    click(&mut window, "History");
    click(&mut window, "Open it: cube-binary.stl");
    window.get_by_label("Back to library");
    assert!(window.query_by_label("Slice Plate 1").is_none());
}

#[test]
fn print_files_from_elsewhere_are_kept_as_they_are() {
    let folder = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "History");
    click(&mut window, "Print files");
    let keep = |window: &mut Window, name: &str, bytes: &[u8]| {
        let path = place.path().join(name);
        fs::write(&path, bytes).unwrap();
        *picked.lock().unwrap() = Some(path);
        click(window, "Keep a file");
    };
    keep(&mut window, "Größe 2.gcode", b"G28\n");
    wait_for(&mut window, "4 bytes, kept just now");
    // Nobody looks into it, so it can be anything.
    keep(&mut window, "Lamp.GCODE.3MF", &[7; 2048]);
    wait_for(&mut window, "2 KB, kept just now");
    shot(&mut window, "print-files");

    // Something else isn't a print file, and there has to be something in it.
    keep(&mut window, "model.stl", b"solid");
    assert!(says(&window, "ends with .gcode or .gcode.3mf."));
    keep(&mut window, "empty.gcode", b"");
    wait_until(&mut window, |window| says(window, "The file is empty."));
    assert!(!says(&window, "empty.gcode") && !says(&window, "model.stl"));

    let copies = tempfile::tempdir().unwrap();
    for (name, bytes) in [
        ("Größe 2.gcode", b"G28\n".to_vec()),
        ("Lamp.GCODE.3MF", vec![7; 2048]),
    ] {
        *picked.lock().unwrap() = Some(copies.path().to_owned());
        click(&mut window, &format!("Save a copy: {name}"));
        let saved = name.replace(".GCODE.3MF", ".gcode.3mf");
        wait_for(&mut window, &format!("{saved} is saved."));
        assert_eq!(fs::read(copies.path().join(saved)).unwrap(), bytes);
    }
    // They're still there next time.
    drop(window);
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "History");
    window.get_by_label("Nothing yet.");
    click(&mut window, "Print files");
    window.get_by_label("Größe 2.gcode");
    window.get_by_label("Lamp.GCODE.3MF");
}

#[test]
fn a_sliced_file_is_not_a_model() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    let path = folder.path().join("Lamp.gcode.3mf");
    let model = repository().join("rust/reference/inputs/two-plates.3mf");
    let bytes = fs::read(model).unwrap_or_else(|_| b"PK".to_vec());
    fs::write(&path, bytes).unwrap();
    *picked.lock().unwrap() = Some(path);
    click(&mut window, "Import model");
    wait_for(&mut window, "This file is already sliced");
    shot(&mut window, "import-sliced");
}

#[test]
fn a_long_history_comes_in_pieces() {
    let folder = tempfile::tempdir().unwrap();
    {
        let store = Store::open(folder.path()).unwrap();
        let staged = store.stage(&mut &b"solid"[..], "part.stl", "original");
        let file = store.save(|c| c.add_asset(&staged.unwrap())).unwrap();
        for _ in 0..60 {
            let payload = json!({ "file": file.0, "unit": "Millimetre", "into": null });
            let job = store.save(|c| c.queue_job("import", &payload)).unwrap();
            store.cancel_job(job).unwrap();
        }
        // What only a newer version knows is left out, and hides nothing else.
        for (kind, payload) in [("print", json!({})), ("import", json!({ "new": 1 }))] {
            let new = store.save(|c| c.queue_job(kind, &payload)).unwrap();
            store.cancel_job(new).unwrap();
        }
    }
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "History");
    let count = |window: &Window| window.query_all_by_label("part.stl").count();
    assert_eq!(count(&window), 48);
    window.get_by_label("Show older ones").scroll_to_me();
    window.run_steps(10);
    click(&mut window, "Show older ones");
    assert_eq!(count(&window), 60);
    assert!(window.query_by_label("Show older ones").is_none());
}
