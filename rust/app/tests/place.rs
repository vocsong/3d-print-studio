//! Where the library is: the first time, after it moved, and when its drive isn't there.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;
use std::{fs, path::Path};
use studio_app::Engine;
use studio_core::is_library;
use studio_ops::Places;
use studio_reference::repository;

fn start(usual: &Path) -> (Window, Picked) {
    let places = Places::new(usual.to_owned());
    let (mut window, picked) = open_somewhere(places, |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        Engine::start(store, worker, Some(nowhere), wake)
    });
    window.run_steps(3);
    (window, picked)
}

fn name(folder: &Path) -> &str {
    folder.file_name().unwrap().to_str().unwrap()
}

#[test]
fn the_first_time_it_asks_where_the_library_should_be() {
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let usual = folder.path().join("usual");
    let (mut window, picked) = start(&usual);
    assert!(says(&window, "Welcome to Vocs 3D Studio"));
    shot(&mut window, "welcome");
    // Nothing is made before somebody said so.
    assert!(!usual.exists());
    fs::write(elsewhere.path().join("holiday.jpg"), "mine").unwrap();
    *picked.lock().unwrap() = Some(elsewhere.path().to_owned());
    click(&mut window, "Choose another folder…");
    let inside = elsewhere.path().join("Vocs 3D Studio");
    assert!(says(&window, name(elsewhere.path())));
    click(&mut window, "Use this folder");
    assert!(says(&window, "Your library is empty."));
    assert!(is_library(&inside) && !is_library(&usual));
    drop(window);

    // The next time it knows.
    let (mut window, picked) = start(&usual);
    assert!(says(&window, "Your library is empty."));
    let cube = repository().join("rust/reference/inputs/cube.glb");
    import(&mut window, &picked, &cube);
    drop(window);

    // The drive isn't connected.
    let away = elsewhere.path().join("away");
    fs::rename(&inside, &away).unwrap();
    let (mut window, picked) = start(&usual);
    assert!(says(&window, "Your library isn't there"));
    shot(&mut window, "library-gone");
    click(&mut window, "Look again");
    assert!(says(&window, "Your library isn't there") && !inside.exists());
    *picked.lock().unwrap() = Some(folder.path().to_owned());
    click(&mut window, "Choose its folder…");
    assert!(says(&window, "There's no library in that folder."));
    // It's found where it is now.
    *picked.lock().unwrap() = Some(away.clone());
    click(&mut window, "Choose its folder…");
    window.run_steps(3);
    assert!(window.query_by_label("Open cube").is_some());
    drop(window);
    let (window, _) = start(&usual);
    assert!(window.query_by_label("Open cube").is_some());
}

#[test]
fn the_library_can_move_to_another_drive() {
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let usual = folder.path().join("usual");
    let (mut window, picked) = start(&usual);
    click(&mut window, "Use this folder");
    let model = |name: &str| repository().join("rust/reference/inputs").join(name);
    import(&mut window, &picked, &model("cube.glb"));
    click(&mut window, "Settings");
    assert!(!says(&window, "from before it moved"));
    // It can't go into itself.
    *picked.lock().unwrap() = Some(usual.join("assets"));
    click_there(&mut window, "Move it…");
    assert!(says(&window, "That's inside the library."));
    *picked.lock().unwrap() = Some(elsewhere.path().to_owned());
    click_there(&mut window, "Move it…");
    assert!(says(&window, "Move your library?"));
    shot(&mut window, "library-move");
    click(&mut window, "Move it");
    wait_until_it_says(&mut window, "Everything is copied.");
    click(&mut window, "Dismiss");
    // Somebody goes on working in between.
    click(&mut window, "Library");
    window.run_steps(3);
    import(&mut window, &picked, &model("two-cubes.stl"));
    click(&mut window, "Move it now");
    wait_until(&mut window, |window| {
        window.query_by_label("Open two-cubes").is_some()
    });
    assert!(window.query_by_label("Open cube").is_some());
    assert!(is_library(elsewhere.path()) && is_library(&usual));

    click(&mut window, "Settings");
    assert!(says(&window, name(elsewhere.path())));
    assert!(says(&window, "One from before it moved is still in"));
    shot(&mut window, "library-moved");
    click_there(&mut window, "Delete that one…");
    click(&mut window, "Delete it for good");
    wait_until_it_says(&mut window, "The old library is gone.");
    wait_until(&mut window, |window| !says(window, "from before it moved"));
    assert!(!is_library(&usual) && !usual.join("assets").exists());
    drop(window);
    let (window, _) = start(&usual);
    assert!(window.query_by_label("Open two-cubes").is_some());
}
