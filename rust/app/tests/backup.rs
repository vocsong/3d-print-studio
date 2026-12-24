//! Making a backup, restoring one, and going back to the library from before.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;
use std::fs;
use studio_reference::repository;

fn titles(window: &Window) -> [bool; 2] {
    ["Open cube-binary", "Open cube"].map(|name| window.query_by_label(name).is_some())
}

#[test]
fn a_backup_brings_a_library_back() {
    let folder = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let model = |name: &str| repository().join("rust/reference/inputs").join(name);
    let (mut window, picked) = open(folder.path());
    import(&mut window, &picked, &model("cube-binary.stl"));
    click(&mut window, "Settings");
    assert!(says(&window, "It has 2 files, "));
    shot(&mut window, "settings-library");
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click(&mut window, "Make a backup…");
    wait_until_it_says(
        &mut window,
        ".studio-backup is complete. It has 1 project in it.",
    );
    let backup = fs::read_dir(place.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let name = backup.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("Vocs 3D Studio 2"), "{name}");
    click(&mut window, "Dismiss");

    // Something else happens afterwards.
    click(&mut window, "Library");
    window.run_steps(3);
    import(&mut window, &picked, &model("cube.glb"));
    click(&mut window, "Library");
    window.run_steps(3);
    assert_eq!(titles(&window), [true, true]);

    click(&mut window, "Settings");
    let odd = place.path().join("odd.studio-backup");
    fs::write(&odd, b"nothing").unwrap();
    *picked.lock().unwrap() = Some(odd);
    click(&mut window, "Restore a backup…");
    assert!(says(
        &window,
        "That isn't a file that Studio made for this."
    ));
    *picked.lock().unwrap() = Some(backup.clone());
    click(&mut window, "Restore a backup…");
    assert!(says(
        &window,
        "It was made just now and has 1 project in it"
    ));
    shot(&mut window, "backup-restore");
    click(&mut window, "Restore it");
    wait_until_it_says(&mut window, "Another library is ready.");
    // Until then, nothing is different.
    click(&mut window, "Library");
    window.run_steps(3);
    assert_eq!(titles(&window), [true, true]);
    shot(&mut window, "backup-ready");
    click(&mut window, "Start over now");
    window.run_steps(6);
    assert_eq!(titles(&window), [true, false]);
    assert!(!says(&window, "Another library is ready."));

    // The way back.
    click(&mut window, "Settings");
    assert!(says(&window, "Libraries that were replaced"));
    shot(&mut window, "settings-old-library");
    let again = window
        .query_all_by_label_contains("Use it again: ")
        .next()
        .unwrap();
    again.click();
    window.run_steps(4);
    wait_until_it_says(&mut window, "Another library is ready.");
    click(&mut window, "Start over now");
    window.run_steps(6);
    assert_eq!(titles(&window), [true, true]);
    click(&mut window, "Settings");
    let delete = window
        .query_all_by_label_contains("Delete it: ")
        .next()
        .unwrap();
    delete.click();
    window.run_steps(4);
    assert!(says(&window, "There's no way back."));
    click(&mut window, "Not now");
    let delete = window
        .query_all_by_label_contains("Delete it: ")
        .next()
        .unwrap();
    delete.click();
    window.run_steps(4);
    click(&mut window, "Delete it for good");
    wait_until_it_says(&mut window, "The old library is gone.");
    wait_until(&mut window, |window| {
        !says(window, "Libraries that were replaced")
    });
}
