//! Finding things to do by their name, and the keys for what's done often.

mod common;

use common::*;
use eframe::egui::{self, Key, Modifiers};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use studio_core::{Filter, Store};
use studio_reference::repository;

const ASK: &str = "What do you want to do?";

fn press_keys(window: &mut Window, modifiers: Modifiers, key: Key) {
    window.key_combination_modifiers(modifiers, &[key]);
    window.run_steps(4);
}

fn command(window: &mut Window, key: Key) {
    press_keys(window, Modifiers::COMMAND, key);
}

/// Opens the search and looks for these words.
fn search(window: &mut Window, words: &str) {
    command(window, Key::K);
    window.get_by_label(ASK);
    type_into(window, ASK, words);
}

/// What the search found, from the top.
fn found(window: &Window) -> Vec<String> {
    let words = window.get_by_role_and_label(egui::accesskit::Role::TextInput, ASK);
    let words = words.rect();
    let rows = window.query_all_by_role(egui::accesskit::Role::Button);
    let rows = rows.filter(|row| {
        let at = row.rect();
        at.top() > words.center().y && (at.width() - words.width()).abs() < 20.0
    });
    let mut rows: Vec<_> = rows
        .map(|row| (row.rect().top(), row.accesskit_node().label()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().filter_map(|(_, name)| name).collect()
}

#[test]
fn anything_can_be_found_by_its_name() {
    let (_folder, mut window, picked) = with_model("two-cubes.stl");
    click(&mut window, "Search…");
    window.get_by_label(ASK);
    shot(&mut window, "search");
    assert!(!says(&window, "Open two-cubes"));
    // It closes without doing anything.
    window.key_press(Key::Escape);
    window.run_steps(4);
    assert!(window.query_by_label(ASK).is_none());

    search(&mut window, "box");
    shot(&mut window, "search-box");
    window.key_press(Key::Enter);
    window.run_steps(4);
    assert!(window.query_by_label(ASK).is_none());
    window.get_by_label("Apply");
    // In the middle of that, only what doesn't get in its way is there.
    search(&mut window, "a");
    let all = found(&window);
    let is_there = |name: &str| all.iter().any(|other| other == name);
    assert!(
        is_there("Look from above") && !is_there("Arrange"),
        "{all:?}"
    );
    window.key_press(Key::Escape);
    window.run_steps(4);
    click(&mut window, "Cancel");

    // From anywhere to any project, and with the arrow keys to the second one.
    command(&mut window, Key::Num3);
    window.get_by_label("What was done");
    search(&mut window, "two cubes");
    window.key_press(Key::Enter);
    window.run_steps(4);
    window.get_by_label("Back to library");
    search(&mut window, "export plate");
    window.key_press(Key::ArrowDown);
    window.run_steps(2);
    let all = found(&window);
    assert_eq!(all[0], "Export: This plate as 3MF", "{all:?}");
    assert_eq!(all[1], "Export: This plate as STL", "{all:?}");
    let place = tempfile::tempdir().unwrap();
    *picked.lock().unwrap() = Some(place.path().to_owned());
    window.key_press(Key::Enter);
    wait_for(&mut window, "two-cubes.stl is saved.");

    search(&mut window, "something else");
    window.get_by_label("Nothing here is called that.");
    window.key_press(Key::Enter);
    window.run_steps(3);
    window.get_by_label("Nothing here is called that.");
}

#[test]
fn what_is_done_often_has_a_key() {
    let (folder, mut window, picked) = with_model("cube-binary.stl");
    let version = || saved(folder.path()).0;
    // Every key is on the list in the settings.
    command(&mut window, Key::Num6);
    window.get_by_label("Your library");
    window
        .get_by_label("Search for anything you can do")
        .scroll_to_me();
    window.run_steps(12);
    shot(&mut window, "settings-keys");
    for (key, there) in [
        (Key::Num2, "Find a model"),
        (Key::Num4, "There's no printer yet."),
        (Key::Num1, "Model library"),
    ] {
        command(&mut window, key);
        assert!(says(&window, there), "{there}");
    }
    command(&mut window, Key::F);
    window.event(egui::Event::Text("cube".to_owned()));
    window.run_steps(3);
    window.get_by_label("Open cube-binary");
    window.event(egui::Event::Text("s".to_owned()));
    window.run_steps(3);
    window.get_by_label("No projects match.");
    command(&mut window, Key::N);
    window.get_by_label("Project name");
    // While something asks, the keys wait.
    command(&mut window, Key::Num3);
    window.get_by_label("Project name");
    click(&mut window, "Close");
    type_into(&mut window, "Search", "cube");
    click(&mut window, "Open cube-binary");

    let before = version();
    // Whoever holds a key down wants that once.
    for pressed in [true, true, true, false] {
        window.event(egui::Event::Key {
            key: Key::A,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        window.run_steps(3);
    }
    assert_eq!(version(), before + 1);
    press_keys(&mut window, Modifiers::NONE, Key::C);
    assert!(says(&window, "Check"));
    command(&mut window, Key::R);
    window.get_by_label("Slice Plate 1");
    press_keys(&mut window, Modifiers::NONE, Key::M);
    assert!(says(&window, "Click two places."));
    assert!(window.query_by_label("Slice Plate 1").is_none());
    window.key_press(Key::Escape);
    window.run_steps(3);

    // On another plate, and what's dropped there with a key for importing.
    click(&mut window, "Add plate");
    window.get_by_label("No objects");
    press_keys(&mut window, Modifiers::NONE, Key::PageUp);
    window.get_by_label("1 object");
    press_keys(&mut window, Modifiers::NONE, Key::PageDown);
    window.get_by_label("No objects");
    let cube = repository().join("rust/reference/inputs/cube.glb");
    *picked.lock().unwrap() = Some(cube);
    command(&mut window, Key::O);
    wait_until(&mut window, |window| {
        window.query_by_label("1 object").is_some()
    });

    // Letters that are typed somewhere stay letters.
    command(&mut window, Key::A);
    let before = version();
    type_into(&mut window, "Name", "Cat");
    window.key_press(Key::A);
    window.run_steps(3);
    assert_eq!(version(), before);
    window.key_press(Key::Enter);
    wait_until(&mut window, |_| version() == before + 1);
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.objects.last().unwrap().name, "Cat");
    drop(window);
    let store = Store::open(folder.path()).unwrap();
    assert_eq!(
        store.library(&Filter::default(), 9).unwrap().projects.len(),
        1
    );
}
