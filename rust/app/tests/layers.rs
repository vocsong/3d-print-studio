//! Looking at the layers of a sliced plate, the way a person would.

mod common;

use common::*;
use eframe::egui::{Key, accesskit::Role};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use std::{fs, path::Path};
use studio_core::Store;
use studio_slicer::{SLICE, SliceRequest, made_up_slice, queue_slice, save_slice};

/// Slices the first plate of the only project, without a slicer: ten layers of a block and of a
/// frame, whatever is on the plate.
fn slice(folder: &Path) {
    let store = Store::open(folder).unwrap();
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
    queue_slice(&store, &request).unwrap();
    let job = store
        .run_next_job(SLICE, |_| made_up_slice(&store), save_slice)
        .unwrap()
        .unwrap();
    assert_eq!(job.error, None);
}

/// A window with a cube whose plate was sliced last time.
fn sliced() -> (tempfile::TempDir, Window, Picked) {
    let (folder, window, _) = with_model("cube-binary.stl");
    drop(window);
    slice(folder.path());
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "Open cube-binary");
    wait_until(&mut window, |window| {
        window
            .query_by_label_contains("Reading the shapes")
            .is_none()
    });
    click(&mut window, "Slice");
    (folder, window, picked)
}

fn says(window: &Window, text: &str) -> bool {
    window.query_by_label_contains(text).is_some()
}

fn layer(window: &Window) -> f64 {
    let slider = window.get_by_role_and_label(Role::Slider, "Layer");
    slider.accesskit_node().numeric_value().unwrap()
}

#[test]
fn the_layers_show_what_is_going_to_be_printed() {
    let (_folder, mut window, picked) = sliced();
    click(&mut window, "See the layers");
    wait_for(&mut window, "Layer 10 of 10");
    window.get_by_label("Plate 1 of cube-binary");
    window.get_by_label("2.00 mm high, 0.20 mm thick");
    window.get_by_label("1 min");
    window.get_by_label("0.3 g of PLA, 0.1 m");
    shot(&mut window, "layers");

    // From layer to layer.
    window.key_press(Key::ArrowDown);
    window.run_steps(2);
    assert_eq!(layer(&window), 9.0);
    window.get_by_label("Layer 9 of 10");
    window.key_press(Key::Home);
    window.run_steps(2);
    window.get_by_label("0.20 mm high, 0.20 mm thick");
    window.key_press(Key::PageUp);
    window.run_steps(2);
    assert_eq!(layer(&window), 10.0);
    click(&mut window, "Next layer with Bridge");
    window.get_by_label("Layer 5 of 10");
    shot(&mut window, "layers-bridge");
    click(&mut window, "Only this layer");
    click(&mut window, "From above");
    shot(&mut window, "layers-one");

    // Hiding everything that's there.
    for name in ["Outer wall", "Sparse infill", "Bridge"] {
        assert!(!says(&window, "Everything on this layer is hidden."));
        click(&mut window, name);
    }
    assert!(says(&window, "Everything on this layer is hidden."));
    click(&mut window, "Travel");
    assert!(!says(&window, "Everything on this layer is hidden."));
    shot(&mut window, "layers-travel");
    for name in ["Travel", "Outer wall", "Sparse infill", "Bridge"] {
        click(&mut window, name);
    }
    window.get_by_role_and_label(Role::ComboBox, "Part").click();
    window.run_steps(4);
    click(&mut window, "Frame");
    shot(&mut window, "layers-frame");
    // Only the block has infill.
    for name in ["Outer wall", "Bridge"] {
        click(&mut window, name);
    }
    assert!(says(&window, "Everything on this layer is hidden."));

    let place = tempfile::tempdir().unwrap();
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click(&mut window, "Save the sliced file");
    wait_for(&mut window, " is saved.");
    let kept = place.path().join("Plate 1 of cube-binary.gcode.3mf");
    assert!(studio_slicer::open_slice(&fs::read(kept).unwrap()).is_ok());

    // The project is still the way it was.
    click(&mut window, "Back");
    window.get_by_label("Slice Plate 1");
}

#[test]
fn lines_in_the_air_are_found_when_asked_for() {
    let (_folder, mut window, _) = sliced();
    click(&mut window, "See the layers");
    wait_for(&mut window, "Layer 10 of 10");
    click(&mut window, "Look for them");
    wait_for(&mut window, "1 line on 1 layer");
    click(&mut window, "Next layer with lines in the air");
    window.get_by_label("Layer 7 of 10");
    window.get_by_label("1 line on this layer, marked.");
    shot(&mut window, "layers-air");
    window.get_by_label("What the slicer said").scroll_to_me();
    window.run_steps(8);
    click(&mut window, "What the slicer said");
    assert!(says(&window, "it used its own."));
}

#[test]
fn prices_are_remembered() {
    let (folder, mut window, _) = sliced();
    click(&mut window, "See the layers");
    wait_for(&mut window, "Layer 10 of 10");
    window.get_by_label("Fill in what you pay to see what this print costs.");
    set_number(&mut window, "A kilo of PLA", "25");
    window.get_by_label("The filament costs SGD 0.01.");
    set_number(&mut window, "Electricity, per kWh", "0.3");
    set_number(&mut window, "The printer uses", "100");
    window.get_by_label("About SGD 0.01");
    shot(&mut window, "layers-costs");
    drop(window);

    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "Open cube-binary");
    click(&mut window, "Slice");
    click(&mut window, "See the layers");
    wait_for(&mut window, "About SGD 0.01");
}

/// The file could have been changed since it was sliced. Then it isn't shown at all.
#[test]
fn a_slice_that_was_changed_is_refused() {
    let (folder, mut window, _) = sliced();
    let files = fs::read_dir(folder.path().join("assets")).unwrap();
    let files = files.flat_map(|folder| fs::read_dir(folder.unwrap().path()).unwrap());
    let mut changed = 0;
    for file in files {
        let path = file.unwrap().path();
        let mut bytes = fs::read(&path).unwrap();
        if bytes.starts_with(b"PK") {
            let middle = bytes.len() / 2;
            bytes[middle] ^= 1;
            fs::write(&path, bytes).unwrap();
            changed += 1;
        }
    }
    assert_eq!(changed, 1);
    click(&mut window, "See the layers");
    wait_for(&mut window, "Slice the plate again to look at its layers.");
    shot(&mut window, "layers-changed");
    assert!(!says(&window, "Layer 10"));
    assert!(window.query_by_label("Save the sliced file").is_none());
    click(&mut window, "Back");
    window.get_by_label("Slice Plate 1");
}
