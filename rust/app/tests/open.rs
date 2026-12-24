//! Files that come from outside: dropped on the window, or opened with Studio by a double-click.

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::Queryable as _;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use studio_app::Engine;
use studio_core::Store;
use studio_ops::{Places, write_backup};
use studio_reference::repository;

fn model(name: &str) -> PathBuf {
    repository().join("rust/reference/inputs").join(name)
}

/// What the system says that is being dragged or dropped.
#[derive(Debug)]
struct Dragged(PathBuf);

impl egui::DroppedFile for Dragged {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("Studio reads files itself")
    }
}

/// Drags files over the window. They stay there until they're dropped.
fn hover(window: &mut Window, files: &[PathBuf]) {
    let hovered = files.iter().map(|file| egui::HoveredFile {
        path: Some(file.clone()),
        ..Default::default()
    });
    window.input_mut().hovered_files = hovered.collect();
    window.run_steps(2);
}

fn drop_files(window: &mut Window, files: &[PathBuf]) {
    hover(window, files);
    let input = window.input_mut();
    input.hovered_files.clear();
    for file in files {
        input.dropped_files.push(Arc::new(Dragged(file.clone())));
    }
    window.run_steps(3);
}

fn new_window() -> (tempfile::TempDir, Window, Picked) {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    (folder, window, picked)
}

#[test]
fn a_file_that_is_dropped_on_the_library_becomes_a_project() {
    let (_folder, mut window, _) = new_window();
    let file = [model("two-cubes.stl")];
    hover(&mut window, &file);
    window.get_by_label("Drop it here to add it to your library");
    shot(&mut window, "drop-library");
    hover(&mut window, &[]);
    assert!(!says(&window, "Drop it here"));

    drop_files(&mut window, &file);
    assert!(!says(&window, "Drop it here"));
    window.get_by_label("Which unit does this file use?");
    window.get_by_label("two-cubes.stl");
    click(&mut window, "Import");
    wait_for(&mut window, "two-cubes.stl is in your library.");
    // Whoever drops files here may have more of them, so the library stays open.
    window.get_by_label("Model library");
    window.get_by_label("Open two-cubes");
}

#[test]
fn files_that_are_dropped_on_a_project_go_on_its_plate() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    click(&mut window, "Add plate");
    let files = [
        model("thin-rib.stl"),
        model("thin-wall.stl"),
        model("cube.glb"),
    ];
    hover(&mut window, &files);
    window.get_by_label("Drop them here to add them to Plate 2");
    shot(&mut window, "drop-plate");
    drop_files(&mut window, &files);
    // Two of them don't say how large they are, and there's one question about both.
    window.get_by_label("Which unit do these 2 files use?");
    window.get_by_label("thin-rib.stl and thin-wall.stl");
    shot(&mut window, "drop-unit");
    click(&mut window, "Import");
    assert!(!says(&window, "Which unit"));
    wait_until(&mut window, |window| says(window, "3 objects"));
    let (_, scene) = saved(folder.path());
    let on_plates: Vec<_> = scene.plates.iter().map(|p| p.objects.len()).collect();
    assert_eq!(on_plates, [1, 3]);

    // In the middle of something else, nothing is added.
    click(&mut window, "Versions");
    hover(&mut window, &files);
    window.get_by_label("Finish what's open first, then drop them here");
    drop_files(&mut window, &files);
    window.run_steps(5);
    assert!(!says(&window, "Which unit"));
    assert_eq!(saved(folder.path()).1.objects.len(), 4);
}

#[test]
fn what_is_opened_with_studio_shows_itself() {
    let (_folder, mut window, _) = new_window();
    window.inbox.add([model("window.step")]);
    wait_for(&mut window, "Back to library");
    window.get_by_label("window");
    // Everything about it is on the page, so nothing is left in the sidebar.
    window.run_steps(5);
    assert!(!says(&window, "window.step is in your library."));

    // Also from another project, and after a question.
    window.inbox.add([model("cube-binary.stl")]);
    wait_for(&mut window, "Which unit does this file use?");
    click(&mut window, "Import");
    wait_until(&mut window, |window| {
        says(window, "From cube-binary.stl") && !says(window, "Reading")
    });
    window.get_by_label("Back to library");

    // Without a file, the user only wants to see Studio.
    window.inbox.add([]);
    let commands = step(&mut window);
    assert!(
        commands.contains(&egui::ViewportCommand::Focus),
        "{commands:?}"
    );
}

#[test]
fn it_does_not_get_in_the_way() {
    let (_folder, mut window, _) = new_window();
    // The user goes somewhere else in the meantime.
    window.inbox.add([model("window.step")]);
    window.run_steps(1);
    click(&mut window, "History");
    wait_for(&mut window, "window.step is in your library.");
    window.run_steps(5);
    window.get_by_label("What was done");
    click(&mut window, "Dismiss");

    // Several at once, and only one could be shown.
    let files = [model("cube.glb"), model("textured.glb")];
    window.inbox.add(files);
    for name in ["cube.glb", "textured.glb"] {
        wait_for(&mut window, &format!("{name} is in your library."));
    }
    window.run_steps(5);
    window.get_by_label("What was done");

    // The user is in the middle of something.
    click(&mut window, "Library");
    click(&mut window, "Open window");
    click(&mut window, "Versions");
    window.inbox.add([model("cube-embedded.gltf")]);
    wait_for(&mut window, "cube-embedded.gltf is in your library.");
    window.run_steps(5);
    window.get_by_label("window");

    // What can't be opened says why.
    window
        .inbox
        .add([model("refused-not-a-zip.3mf"), model("nothing.pdf")]);
    wait_for(&mut window, "refused-not-a-zip.3mf wasn't imported.");
    wait_for(&mut window, "nothing.pdf: ");
}

#[test]
fn a_backup_and_a_project_can_be_opened_too() {
    let place = tempfile::tempdir().unwrap();
    let (backup, project) = (
        place.path().join("Old.studio-backup"),
        place.path().join("Lamp.studio-project"),
    );
    {
        let (folder, window, _) = with_model("cube.glb");
        drop(window);
        let store = Store::open(folder.path()).unwrap();
        write_backup(&store, &backup, &|_, _| {}, &|| Ok(())).unwrap();
        let id = store.projects().unwrap()[0].id;
        studio_ops::save_project(&store, id, &project, &|| Ok(())).unwrap();
    }
    let (_folder, mut window, _) = new_window();
    hover(&mut window, std::slice::from_ref(&project));
    window.get_by_label("Drop it here to open it");
    hover(&mut window, &[]);
    window.inbox.add([project]);
    wait_for(&mut window, "Back to library");
    window.get_by_label("cube");
    drop_files(&mut window, &[backup]);
    window.get_by_label("Restore this backup?");
    shot(&mut window, "drop-backup");
}

#[test]
fn a_file_waits_until_there_is_a_library() {
    let folder = tempfile::tempdir().unwrap();
    let places = Places::new(folder.path().join("usual"));
    let (mut window, _) = open_somewhere(places, |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        Engine::start(store, worker, Some(nowhere), wake)
    });
    window.inbox.add([model("window.step")]);
    window.run_steps(5);
    assert!(says(&window, "Welcome to Vocs 3D Studio"));
    click(&mut window, "Use this folder");
    wait_for(&mut window, "Back to library");
    window.get_by_label("window");
}

#[test]
fn models_that_appear_in_a_folder_are_imported() {
    let (folder, mut window, picked) = new_window();
    let downloads = tempfile::tempdir().unwrap();
    let save = |name: &str| {
        std::fs::copy(model(name), downloads.path().join(name)).unwrap();
    };
    save("cube.glb");
    click(&mut window, "Settings");
    let choice = "Import models that appear in a folder";
    *picked.lock().unwrap() = Some(folder.path().join("assets"));
    click_there(&mut window, choice);
    window.get_by_label("That's the library itself. Pick another folder.");
    *picked.lock().unwrap() = Some(downloads.path().to_owned());
    click_there(&mut window, choice);
    let name = downloads.path().file_name().unwrap().to_str().unwrap();
    assert!(says(&window, name));
    shot(&mut window, "settings-watched");
    // Two that are new, and nobody asks for their unit.
    save("two-cubes.stl");
    save("window.step");
    for name in ["two-cubes.stl", "window.step"] {
        wait_for(&mut window, &format!("{name} is in your library."));
    }
    click(&mut window, "Library");
    for title in ["Open two-cubes", "Open window"] {
        window.get_by_label(title);
    }
    // This one was there before.
    assert!(window.query_by_label("Open cube").is_none());
    click(&mut window, "Settings");
    click_there(&mut window, choice);
    assert!(!says(&window, name));
}
