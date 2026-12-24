//! Making a backup, restoring one, and going back to the library from before.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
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
    open_settings(&mut window);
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

    open_settings(&mut window);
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
    open_settings(&mut window);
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
    open_settings(&mut window);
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

#[test]
fn studio_can_make_backups_by_itself() {
    let (folder, mut window, picked) = with_model("cube-binary.stl");
    let (place, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let files = |place: &tempfile::TempDir| fs::read_dir(place.path()).unwrap().count();
    let choice = "Make backups by itself";
    open_settings(&mut window);
    // Nobody picked a folder.
    click(&mut window, choice);
    assert!(!says(&window, "Every week"));
    *picked.lock().unwrap() = Some(folder.path().join("assets"));
    click(&mut window, choice);
    window.get_by_label("That's inside the library. A backup is only of use somewhere else.");
    let odd = other.path().join("odd.studio-backup");
    fs::write(&odd, b"nothing").unwrap();
    *picked.lock().unwrap() = Some(odd.clone());
    click(&mut window, "Restore a backup…");
    let unread = "That isn't a file that Studio made for this.";
    assert!(says(&window, unread));
    fs::remove_file(odd).unwrap();
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click(&mut window, choice);
    // The first one comes at once, and nobody has to do anything about it.
    wait_until_it_says(&mut window, "Studio last did that just now.");
    assert_eq!(files(&place), 1);
    // What the user may not have read yet is still there.
    assert!(says(&window, unread));
    assert!(is_on(&window, "Every week") && !says(&window, "is complete."));
    assert!(says(&window, "They're on the same drive as your library."));
    shot(&mut window, "settings-automatic");

    pick(&mut window, "Every day");
    set_number(&mut window, "Backups to keep", "5");
    *picked.lock().unwrap() = Some(other.path().join("away"));
    click(&mut window, "Another folder…");
    let away = "The folder for backups isn't there";
    wait_until_it_says(&mut window, away);
    assert!(says(&window, unread));
    shot(&mut window, "settings-automatic-failed");
    *picked.lock().unwrap() = Some(other.path().to_owned());
    click(&mut window, "Another folder…");
    wait_until(&mut window, |_| files(&other) == 1);
    wait_until_it_says(&mut window, "Studio last did that just now.");
    assert!(says(&window, unread) && !says(&window, away));
    // It's remembered, and there's nothing to do for now.
    drop(window);
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    open_settings(&mut window);
    assert!(is_on(&window, "Every day") && !is_on(&window, "Every week"));
    let keep = window.get_by_role_and_label(Role::SpinButton, "Backups to keep");
    assert_eq!(keep.value().as_deref(), Some("5"));
    click(&mut window, choice);
    assert!(!says(&window, "Every day"));
    assert_eq!((files(&place), files(&other)), (1, 1));
}
