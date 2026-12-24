//! Slicing a plate, the way a person would.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use std::path::PathBuf;
use studio_app::Engine;
use studio_reference::repository;

fn model(name: &str) -> PathBuf {
    repository().join("rust/reference/inputs").join(name)
}

fn says(window: &Window, text: &str) -> bool {
    window.query_by_label_contains(text).is_some()
}

/// A window with a slicer that seems to be there, until it has to do something.
fn with_made_up_slicer(name: &str) -> (tempfile::TempDir, Window, Picked) {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open_with(folder.path(), |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        let engine = Engine::start(store, worker, Some(nowhere), wake)?;
        Ok(engine.with_slicer(studio_slicer::made_up_engine()))
    });
    import(&mut window, &picked, &model(name));
    (folder, window, picked)
}

fn can_slice(window: &Window) -> bool {
    let button = window.get_by_role_and_label(Role::Button, "Slice now");
    !button.accesskit_node().is_disabled()
}

/// The reason depends on the system, but there's always one.
const NO_SLICER: &str = if cfg!(windows) {
    "Slicing needs Bambu Studio 2.9.1"
} else {
    "Slicing only works on Windows so far."
};

#[test]
fn without_a_slicer_it_says_what_is_missing() {
    let (_folder, mut window, _) = with_model("cube-binary.stl");
    click(&mut window, "Slice");
    wait_until(&mut window, |window| says(window, NO_SLICER));
    shot(&mut window, "slice-missing");
    click(&mut window, "Look again");
    wait_until(&mut window, |window| says(window, NO_SLICER));
    click(&mut window, "Close");
    assert!(!says(&window, NO_SLICER));
}

#[test]
fn what_is_in_the_way_is_said_before_slicing() {
    let (_folder, mut window, _) = with_made_up_slicer("cube-binary.stl");
    click(&mut window, "Slice");
    assert!(is_on(&window, "PLA, 0.2 mm layers"));
    window.get_by_label("Slice Plate 1");
    assert!(can_slice(&window));
    shot(&mut window, "slice-settings");
    click(&mut window, "All settings");
    window.get_by_label("Standard");
    shot(&mut window, "slice-all-settings");
    click(&mut window, "Fewer settings");
    // Without a filament of its own, the part takes any.
    click(&mut window, "PETG, 0.2 mm layers");
    assert!(can_slice(&window));
    press(&mut window, "cube-binary");
    window
        .get_by_role_and_label(Role::RadioButton, "PLA")
        .click();
    window.run_steps(4);
    window.get_by_label("The parts are PLA, but these settings are for PETG.");
    assert!(!can_slice(&window));
    click(&mut window, "PLA, 0.2 mm layers");
    assert!(can_slice(&window));

    set_number(&mut window, "Position X", "-3");
    let beside = "cube-binary isn't completely over the bed. Move it.";
    window.get_by_label(beside);
    assert!(!can_slice(&window));
    shot(&mut window, "slice-in-the-way");
    set_number(&mut window, "Position X", "30");
    assert!(!says(&window, beside) && can_slice(&window));

    // The checks take its place, and the other way around.
    click(&mut window, "Check it first");
    window.get_by_label("Checks of Plate 1");
    assert!(window.query_by_label("Slice now").is_none());
    click(&mut window, "Slice");
    assert!(window.query_by_label("Checks of Plate 1").is_none());
    // Another plate has its own.
    click(&mut window, "Add plate");
    assert!(window.query_by_label("Slice now").is_none());
    assert!(window.query_by_label("Slice").is_none(), "it's empty");
}

#[test]
fn what_the_print_leaves_out_has_to_be_agreed_with() {
    let (_folder, mut window, _) = with_made_up_slicer("cube.glb");
    click(&mut window, "Arrange");
    click(&mut window, "Slice");
    shot(&mut window, "slice-left-out");
    window.get_by_label("Colours and pictures from the file aren't printed.");
    assert!(!can_slice(&window));
    click(&mut window, "That's fine");
    assert!(can_slice(&window));
    // It was about these settings, and about the plate as it is now.
    click(&mut window, "PETG, 0.2 mm layers");
    assert!(!can_slice(&window));
    click(&mut window, "PLA, 0.2 mm layers");
    assert!(can_slice(&window));
    click(&mut window, "Undo");
    click(&mut window, "Redo");
    assert!(!can_slice(&window));
}

#[test]
fn a_slice_that_fails_says_why() {
    let (_folder, mut window, _) = with_made_up_slicer("cube-binary.stl");
    click(&mut window, "Slice");
    click(&mut window, "Slice now");
    // The slicer isn't really there.
    wait_until(&mut window, |window| says(window, NO_SLICER));
    shot(&mut window, "slice-failed");
    assert!(can_slice(&window), "it can be tried again");
    // The card says it, so the sidebar doesn't have to.
    assert!(!says(&window, "wasn't sliced"));
    click(&mut window, "Close");
    assert!(!says(&window, "wasn't sliced"));
    click(&mut window, "Slice");
    assert!(says(&window, NO_SLICER), "it's still known");
}

/// With the real Bambu Studio. A person can take the file from here to a printer.
#[test]
#[ignore = "needs Bambu Studio 2.9.1"]
fn a_plate_is_sliced_and_the_file_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open_with(folder.path(), |store, worker, wake| {
        Engine::start(store, worker, None, wake)
    });
    import(&mut window, &picked, &model("cube-binary.stl"));
    press(&mut window, "cube-binary");
    set_number(&mut window, "Size X", "20");
    set_number(&mut window, "Position X", "128");
    set_number(&mut window, "Position Y", "128");
    click(&mut window, "Slice");
    wait_until(&mut window, |window| says(window, "PLA, 0.2 mm layers"));
    window.get_by_label("15%, grid");
    click(&mut window, "Slice now");
    shot(&mut window, "slicing");
    wait_until(&mut window, |window| says(window, "in 100 layers"));
    window.get_by_label("16 min");
    window.get_by_label("3.6 g of PLA, 1.2 m, in 100 layers");
    window.get_by_label("Estimated by Bambu Studio 2.9.1.");
    shot(&mut window, "sliced");

    let place = tempfile::tempdir().unwrap();
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click(&mut window, "Save the sliced file");
    wait_for(&mut window, " is saved.");
    let kept = place.path().join("Plate 1 of cube-binary.gcode.3mf");
    let kept = std::fs::read(kept).unwrap();
    let opened = studio_slicer::open_slice(&kept).unwrap();
    assert_eq!(opened.path.layers.len(), 100);

    click(&mut window, "See the layers");
    wait_until(&mut window, |window| says(window, "Layer 100 of 100"));
    shot(&mut window, "sliced-layers");
    click(&mut window, "Next layer with Bridge");
    shot(&mut window, "sliced-layers-bridge");
    click(&mut window, "From above");
    shot(&mut window, "sliced-layers-above");
    click(&mut window, "Back");

    // Moving the part makes it out of date. Moving it back doesn't change what was sliced.
    let stale = "The plate changed since this was sliced.";
    assert!(!says(&window, stale));
    set_number(&mut window, "Position X", "100");
    window.get_by_label(stale);
    set_number(&mut window, "Position X", "128");
    assert!(!says(&window, stale));
    click(&mut window, "Add plate");
    click(&mut window, "Plate 1");
    click(&mut window, "Slice");
    assert!(!says(&window, stale), "another plate doesn't matter");

    // It goes on while the user is somewhere else.
    window.get_by_label("Slice now").click();
    window.run_steps(1);
    window.get_by_label("Library").click();
    window.run_steps(2);
    wait_for(&mut window, "Slicing Plate 1 of cube-binary…");
    shot(&mut window, "slicing-elsewhere");
    wait_for(
        &mut window,
        "Plate 1 of cube-binary is sliced. It takes 16 min.",
    );
    shot(&mut window, "sliced-elsewhere");
    click(&mut window, "Show it");
    window.get_by_label("Slice Plate 1");
    window.get_by_label("16 min");
    assert!(!says(&window, "is sliced."));
}
