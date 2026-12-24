//! Saving files for other programs, the way a person would.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use std::fs;
use studio_mesh::{Mesh, Unit};

/// Picks something from the Export menu, and goes along with the suggested name.
fn export(window: &mut Window, picked: &Picked, item: &str, to: &std::path::Path) {
    click(window, "Export");
    *picked.lock().unwrap() = Some(to.to_owned());
    click(window, item);
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let files = fs::read_dir(folder).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort();
    names
}

#[test]
fn a_project_is_exported_and_opened_again() {
    let place = tempfile::tempdir().unwrap();
    let (folder, mut window, picked) = with_model("bambu-project.3mf");
    let before = saved(folder.path()).1;
    export(&mut window, &picked, "All plates as 3MF", place.path());
    wait_for(&mut window, "bambu-project.3mf is saved.");
    window.get_by_label_contains("The paint from another slicer is still in it");
    window.get_by_label_contains("Parts that don't print are switched off in it.");
    shot(&mut window, "exported");
    export(&mut window, &picked, "This plate as 3MF", place.path());
    wait_until(&mut window, |window| {
        window.query_all_by_label_contains(" is saved.").count() == 2
    });
    assert_eq!(names(place.path()).len(), 2);
    let plate = names(place.path()).remove(0);
    assert!(
        plate.starts_with("bambu-project - ") && plate.ends_with(".3mf"),
        "{plate}"
    );
    // Both cards go away once they're read.
    for _ in 0..2 {
        window.get_all_by_label("Dismiss").next().unwrap().click();
        window.run_steps(3);
    }
    assert!(window.query_by_label_contains("is saved.").is_none());

    // Opened again, everything is where it was. Windows take turns, so this one closes first.
    drop(window);
    let (folder, window, _) = with_file(&place.path().join("bambu-project.3mf"));
    let after = saved(folder.path()).1;
    assert_eq!(
        (after.plates, after.filaments),
        (before.plates, before.filaments)
    );
    for (new, old) in after.objects.iter().zip(&before.objects) {
        assert_eq!((&new.name, new.transform), (&old.name, old.transform));
        assert_eq!(new.vendor_paint, old.vendor_paint);
        assert_eq!(new.group, old.group);
    }
    window.get_by_label_contains("Studio wrote this file");
}

#[test]
fn picked_parts_are_exported_in_other_formats() {
    let place = tempfile::tempdir().unwrap();
    let (_folder, mut window, picked) = with_model("two-cubes.stl");
    // Nothing is picked, so it's the whole plate.
    export(&mut window, &picked, "This plate as STL", place.path());
    wait_for(&mut window, "two-cubes.stl is saved.");
    let read = |name: &str| fs::read(place.path().join(name)).unwrap();
    let mesh = Mesh::from_stl(&read("two-cubes.stl"), Unit::Millimetre).unwrap();
    assert_eq!(mesh.report().components, 2);
    click(&mut window, "Dismiss");

    // A mesh can't be exact, and it says so.
    press(&mut window, "two-cubes");
    export(&mut window, &picked, "Picked parts as STEP", place.path());
    wait_for(
        &mut window,
        "two-cubes.step wasn't saved. STEP files need exact shapes",
    );
    shot(&mut window, "export-refused");
    click(&mut window, "Dismiss");
    export(&mut window, &picked, "Picked parts as GLB", place.path());
    wait_for(&mut window, "two-cubes.glb is saved.");
    click(&mut window, "Dismiss");
    assert_eq!(names(place.path()), ["two-cubes.glb", "two-cubes.stl"]);

    // A name that says it's something else.
    export(
        &mut window,
        &picked,
        "Picked parts as STL",
        &place.path().join("cubes.3mf"),
    );
    window.get_by_label_contains("Its name has to end with .stl.");
    click(&mut window, "Dismiss");
    // Changing one's mind.
    click(&mut window, "Export");
    shot(&mut window, "export-menu");
    click(&mut window, "Picked parts as STL");
    assert_eq!(names(place.path()).len(), 2);
}

#[test]
fn a_part_from_dimensions_is_exported_exactly() {
    let place = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "New project");
    type_into(&mut window, "Project name", "Shelf: left/right");
    click(&mut window, "Create");
    // There's nothing to export yet.
    click(&mut window, "Export");
    let button = window.get_by_role_and_label(Role::Button, "This plate as 3MF");
    assert!(button.accesskit_node().is_disabled());
    click(&mut window, "Export");
    click(&mut window, "Add");
    click(&mut window, "Bracket");
    wait_for(&mut window, "The view shows how it would be.");
    click(&mut window, "Apply");
    wait_until(&mut window, |window| {
        window.query_by_label("Apply").is_none()
    });
    // The new part is picked already.
    export(&mut window, &picked, "Picked parts as STEP", place.path());
    wait_for(&mut window, "Bracket.step is saved.");
    export(&mut window, &picked, "This plate as 3MF", place.path());
    wait_for(&mut window, "Shelf- left-right.3mf is saved.");
    let step = fs::read(place.path().join("Bracket.step")).unwrap();
    assert!(step.starts_with(b"ISO-10303-21;"));
    // It's still made from dimensions when it comes back.
    drop(window);
    let (folder, _window, _) = with_file(&place.path().join("Shelf- left-right.3mf"));
    assert!(saved(folder.path()).1.objects[0].recipe.is_some());
}

/// From one computer to another, with everything that belongs to it.
#[test]
fn a_whole_project_moves_to_another_library() {
    let place = tempfile::tempdir().unwrap();
    let (folder, mut window, picked) = with_model("textured.glb");
    let first = saved(folder.path()).1;
    press(&mut window, &first.objects[0].name);
    click(&mut window, "Copy");
    export(&mut window, &picked, "The whole project", place.path());
    wait_for(&mut window, "textured.studio-project is saved.");
    shot(&mut window, "project-saved");
    let (version, before) = saved(folder.path());
    assert!(version == 2 && before.objects.len() > first.objects.len());
    drop(window);

    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    let bring = |window: &mut Window, name: &str| {
        *picked.lock().unwrap() = Some(place.path().join(name));
        click(window, "Import model");
    };
    fs::write(place.path().join("odd.studio-project"), "nothing").unwrap();
    bring(&mut window, "odd.studio-project");
    wait_for(
        &mut window,
        "odd.studio-project wasn't opened. That isn't a file that Studio made for this.",
    );
    shot(&mut window, "project-refused");
    click(&mut window, "Dismiss");
    bring(&mut window, "textured.studio-project");
    wait_for(&mut window, "textured.studio-project is in your library.");
    shot(&mut window, "project-came");
    click(&mut window, "Open it");
    wait_until(&mut window, |window| {
        let reading = window.query_by_label_contains("Reading the shapes");
        reading.is_none() && window.query_by_label("Undo").is_some()
    });
    assert!(
        window
            .query_by_label_contains("is in your library")
            .is_none()
    );
    let (version, after) = saved(folder.path());
    assert_eq!((version, &after.plates), (2, &before.plates));
    for (new, old) in after.objects.iter().zip(&before.objects) {
        assert_eq!((&new.name, new.transform), (&old.name, old.transform));
        assert_eq!((new.report, new.bounds), (old.report, old.bounds));
        assert!(new.texture.is_some());
    }
    shot(&mut window, "project-opened");
    // What came before is there as well.
    click(&mut window, "Undo");
    let undone = saved(folder.path()).1;
    assert_eq!(undone.objects.len(), first.objects.len());
    click(&mut window, "Versions");
    window.get_by_label("Imported a file");
}
