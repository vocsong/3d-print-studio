//! Making and changing shapes, the way a person would.

mod common;

use common::*;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::kittest::Queryable as _;
use studio_mesh::Mesh;
use studio_reference::repository;
use studio_scene::{Base, EdgeKind};

const READY: &str = "The view shows how it would be.";

/// Waits until the open tool has something to show.
fn ready(window: &mut Window) {
    // A change takes a moment to be noticed.
    window.run_steps(3);
    wait_until(window, |window| {
        window.query_by_label(READY).is_some() && window.query_by_label("Trying it out…").is_none()
    });
}

/// Presses the tool's button, then waits until the project has this version.
fn apply(window: &mut Window) {
    click(window, "Apply");
    wait_until(window, |window| window.query_by_label("Apply").is_none());
    window.run_steps(2);
}

fn pick(window: &mut Window, menu: &str, item: &str) {
    click(window, menu);
    // A part in the list can have the same name. The menu above the list comes first.
    let found = window.get_all_by_role_and_label(Role::Button, item).next();
    found.unwrap().click();
    window.run_steps(4);
}

fn new_project(name: &str) -> (tempfile::TempDir, Window, Picked) {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "New project");
    type_into(&mut window, "Project name", name);
    click(&mut window, "Create");
    (folder, window, picked)
}

/// Clicks the view, this far from its middle.
fn click_view(window: &mut Window, away: egui::Vec2) {
    let at = window.get_by_label("3D view").rect().center() + away;
    window.event(egui::Event::PointerMoved(at));
    window.run_steps(1);
    window.drag_at(at);
    window.run_steps(1);
    window.drop_at(at);
    window.run_steps(3);
}

fn near(found: f64, expected: f64) {
    assert!((found - expected).abs() < 1e-3, "{found} isn't {expected}");
}

#[test]
fn a_part_is_made_from_dimensions_and_changed_later() {
    let (folder, mut window, _) = new_project("Parts");
    pick(&mut window, "Add", "Block");
    ready(&mut window);
    assert_eq!(saved(folder.path()).0, 1, "nothing is saved yet");
    set_number(&mut window, "Width", "40");
    ready(&mut window);
    window.get_by_label("40.00 mm");
    shot(&mut window, "tool-new-block");
    apply(&mut window);
    let (version, scene) = saved(folder.path());
    assert_eq!(version, 2);
    let bounds = scene.objects[0].bounds;
    assert_eq!(bounds.size(), [40.0, 20.0, 20.0]);
    // In the middle of the bed.
    assert_eq!(bounds.min, [108.0, 118.0, 0.0]);

    // It's picked, so it can be changed right away.
    click(&mut window, "Change dimensions");
    click(&mut window, "Round");
    set_number(&mut window, "Corner size", "4");
    click(&mut window, "Add a hole");
    set_number(&mut window, "Hole 1 diameter", "6");
    set_number(&mut window, "Hole 1 repeats", "2");
    set_number(&mut window, "Hole 1 spacing X", "12");
    ready(&mut window);
    shot(&mut window, "tool-dimensions");
    apply(&mut window);
    let (version, scene) = saved(folder.path());
    assert_eq!(version, 3);
    let recipe = scene.objects[0].recipe.as_ref().unwrap();
    assert!(matches!(recipe.base, Base::Block { width: 40.0, .. }));
    let edges = recipe.edges.unwrap();
    assert_eq!((edges.kind, edges.size), (EdgeKind::Round, 4.0));
    let holes = recipe.holes[0];
    assert_eq!((recipe.holes.len(), holes.count), (1, 2));
    assert_eq!((holes.diameter, holes.step), (6.0, [12.0, 0.0, 0.0]));
    // Both holes went all the way through.
    let holes = 2.0 * 20.0 * 9.0 * std::f64::consts::PI;
    let corners = 20.0 * 16.0 * (4.0 - std::f64::consts::PI);
    let volume = scene.objects[0].report.volume.unwrap();
    let expected = 16_000.0 - holes - corners;
    assert!((volume - expected).abs() < 20.0, "{volume}, not {expected}");

    // The next part doesn't go on top of the first.
    pick(&mut window, "Add", "Cylinder");
    ready(&mut window);
    shot(&mut window, "tool-second-part");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let (a, b) = (scene.objects[0].bounds, scene.objects[1].bounds);
    let apart = (0..2).any(|axis| a.max[axis] < b.min[axis] || b.max[axis] < a.min[axis]);
    assert!(apart, "{a:?} {b:?}");
    window.get_by_label("Versions");
}

#[test]
fn a_tool_saves_nothing_until_asked_and_cancel_puts_everything_back() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    set_number(&mut window, "Size X", "20");
    let before = saved(folder.path());
    pick(&mut window, "Change shape", "Cut in two");
    ready(&mut window);
    shot(&mut window, "tool-cut");
    // Nothing else can change the project meanwhile.
    window.key_press(egui::Key::Delete);
    window.run_steps(3);
    click(&mut window, "Cancel");
    window.get_by_label("1 object");
    assert_eq!(saved(folder.path()), before);
    let left = |name: &str| {
        let entries = std::fs::read_dir(folder.path().join(name)).unwrap();
        entries.count()
    };
    assert_eq!((left("work"), left("incoming")), (0, 0));

    // Escape does the same.
    pick(&mut window, "Change shape", "Cut in two");
    ready(&mut window);
    window.key_press(egui::Key::Escape);
    window.run_steps(3);
    window.get_by_label("1 object");
    assert_eq!(saved(folder.path()), before);

    // What was typed last is what counts, even if there was no time to look at it.
    pick(&mut window, "Change shape", "Cut in two");
    click(&mut window, "Width");
    set_number(&mut window, "From the left", "5");
    click(&mut window, "Left");
    apply(&mut window);
    let (version, scene) = saved(folder.path());
    assert_eq!((version, scene.objects.len()), (before.0 + 1, 1));
    near(scene.objects[0].bounds.size()[0], 5.0);
    click(&mut window, "Undo");
    assert_eq!(saved(folder.path()).1, before.1);
}

#[test]
fn a_cut_that_misses_is_explained_and_can_be_corrected() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    pick(&mut window, "Change shape", "Cut in two");
    set_number(&mut window, "From the bottom", "0");
    wait_for(&mut window, "the cut doesn't go through the model");
    assert!(window.query_by_label(READY).is_none());
    window.get_by_label("Apply").click();
    window.run_steps(6);
    window.get_by_label("Cancel");
    set_number(&mut window, "From the bottom", "0.25");
    ready(&mut window);
    // Enter in a box only finishes the number. Pressed again, it's the same as Apply.
    assert_eq!(saved(folder.path()).0, 1);
    window.key_press(egui::Key::Enter);
    window.run_steps(1);
    wait_until(&mut window, |window| {
        window.query_by_label("Apply").is_none()
    });
    window.run_steps(2);
    let (version, scene) = saved(folder.path());
    assert_eq!((version, scene.objects.len()), (2, 2));
    near(scene.objects[0].bounds.size()[2], 0.75);
    near(scene.objects[1].bounds.size()[2], 0.25);
    // Both halves are picked now.
    window.get_by_label("2 objects picked");
}

#[test]
fn clicking_the_part_says_where_a_hole_goes() {
    let (folder, mut window, _) = new_project("Holes");
    pick(&mut window, "Add", "Block");
    apply(&mut window);
    click(&mut window, "Fit");
    click(&mut window, "From above");
    pick(&mut window, "Change shape", "Drill a hole");
    ready(&mut window);
    // Seen from above, the middle of the view is the middle of the part.
    click_view(&mut window, egui::vec2(60.0, 30.0));
    ready(&mut window);
    shot(&mut window, "tool-drill");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let object = &scene.objects[0];
    let hole = object.recipe.as_ref().unwrap().holes[0];
    let [x, y, z] = hole.start;
    assert!(x > 11.0 && x < 19.0 && y > 2.0 && y < 9.5, "{x} {y}");
    near(z, 20.01);
    assert_eq!(hole.direction, [0.0, 0.0, -1.0]);
    let volume = object.report.volume.unwrap();
    let expected = 8000.0 - 80.0 * std::f64::consts::PI;
    assert!((volume - expected).abs() < 1.0, "{volume}, not {expected}");

    // The next click is on the part as it is, not on the hole that's shown.
    pick(&mut window, "Change shape", "Drill a hole");
    for _ in 0..2 {
        click_view(&mut window, egui::vec2(-60.0, 0.0));
        ready(&mut window);
    }
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let holes = &scene.objects[0].recipe.as_ref().unwrap().holes;
    near(holes[1].start[2], 20.01);
}

/// The volume of a hole that's 4 mm wide. Its circle is a shape with 64 sides.
fn hole(depth: f64) -> f64 {
    let sides = 64.0;
    sides / 2.0 * (std::f64::consts::TAU / sides).sin() * 4.0 * depth
}

#[test]
fn holes_go_all_the_way_through_the_longest_part() {
    let (folder, mut window, _) = new_project("Pole");
    pick(&mut window, "Add", "Block");
    set_number(&mut window, "Height", "10000");
    ready(&mut window);
    apply(&mut window);
    let volume = || saved(folder.path()).1.objects[0].report.volume.unwrap();
    let whole = 20.0 * 20.0 * 10_000.0;
    assert_eq!(volume(), whole);

    pick(&mut window, "Change shape", "Drill a hole");
    ready(&mut window);
    apply(&mut window);
    let drilled = whole - hole(10_000.0);
    assert!((volume() - drilled).abs() < 0.03, "{}", volume());
    // It still has its dimensions.
    assert!(saved(folder.path()).1.objects[0].recipe.is_some());

    click(&mut window, "Undo");
    pick(&mut window, "Change shape", "Cut an opening");
    set_number(&mut window, "Size Z", "10000");
    set_number(&mut window, "Corner Z", "0");
    ready(&mut window);
    apply(&mut window);
    assert!((volume() - whole * 0.75).abs() < 0.03, "{}", volume());

    // Anything longer is refused, instead of being drilled halfway.
    click(&mut window, "Undo");
    click(&mut window, "Keep the proportions");
    set_number(&mut window, "Size Z", "10002");
    pick(&mut window, "Change shape", "Drill a hole");
    window.run_steps(3);
    window.get_by_label("The other side is too far. A hole can be 10,000 mm deep.");
}

#[test]
fn a_hole_in_a_stretched_part_goes_where_it_was_clicked() {
    let (folder, mut window, _) = new_project("Stretched");
    pick(&mut window, "Add", "Block");
    apply(&mut window);
    click(&mut window, "Keep the proportions");
    set_number(&mut window, "Size X", "60");
    click(&mut window, "Fit");
    click(&mut window, "From above");
    // Drilled as a mesh, to see where the click lands on the plate.
    pick(&mut window, "Change shape", "Drill a hole");
    click_view(&mut window, egui::vec2(90.0, 0.0));
    let place = window.get_by_role_and_label(Role::SpinButton, "Position X");
    let place = place.value().unwrap();
    let place: f64 = place.trim_start_matches("X ").parse().unwrap();
    assert!(place > 135.0 && place < 155.0, "{place}");
    click(&mut window, "Cancel");

    click(&mut window, "Change dimensions");
    click(&mut window, "Add a hole");
    click_view(&mut window, egui::vec2(90.0, 0.0));
    ready(&mut window);
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let object = &scene.objects[0];
    let hole = object.recipe.as_ref().unwrap().holes[0];
    // The part itself is still 20 mm wide.
    assert!(hole.start[0] > 10.0 && hole.start[0] < 20.0, "{hole:?}");
    let [x, _, z] = object.transform.apply(hole.start);
    assert!((x - place).abs() < 0.01, "{x} isn't {place}");
    near(z, 20.0);
    assert_eq!(hole.direction, [0.0, 0.0, -1.0]);
}

#[test]
fn text_and_pictures_go_on_a_part_or_stand_alone() {
    let (folder, mut window, picked) = new_project("Labels");
    pick(&mut window, "Add", "Text");
    window.get_by_label("Type the text first.");
    type_into(&mut window, "Text", "Hi 5");
    ready(&mut window);
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.objects[0].name, "Hi 5");
    let [width, height, thick] = scene.objects[0].bounds.size();
    let block = 10.0 / 7.0;
    // Blocks reach a little into the next ones.
    assert!((width - 23.0 * block).abs() < 0.1 && (height - 10.0).abs() < 0.1);
    near(thick, 2.0);

    pick(&mut window, "Add", "Label");
    ready(&mut window);
    apply(&mut window);
    pick(&mut window, "Change shape", "Put text on it");
    type_into(&mut window, "Text", "SPARE");
    set_number(&mut window, "Letter height", "6");
    ready(&mut window);
    shot(&mut window, "tool-text");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    near(scene.objects[1].bounds.max[2], 2.6);
    // Cut in instead.
    click(&mut window, "Undo");
    pick(&mut window, "Change shape", "Put text on it");
    type_into(&mut window, "Text", "SPARE");
    set_number(&mut window, "Letter height", "6");
    click(&mut window, "Cut in");
    ready(&mut window);
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    near(scene.objects[1].bounds.max[2], 2.0);
    let before = 40.0 * 20.0 * 2.0 - 2.0 * 2.25 * std::f64::consts::PI;
    assert!(scene.objects[1].report.volume.unwrap() < before - 5.0);

    // Something that isn't a picture is refused before anything opens.
    *picked.lock().unwrap() = Some(repository().join("README.md"));
    pick(&mut window, "Add", "Picture…");
    window.get_by_label_contains("can't read that picture");
    click(&mut window, "Dismiss");
    *picked.lock().unwrap() = Some(folder.path().join("logo.png"));
    let logo = image::GrayImage::from_fn(60, 40, |x, y| {
        let (x, y) = (f64::from(x) - 30.0, f64::from(y) - 20.0);
        image::Luma([if (x * x + y * y).sqrt() < 18.0 {
            0
        } else {
            255
        }])
    });
    logo.save(folder.path().join("logo.png")).unwrap();
    pick(&mut window, "Add", "Picture…");
    ready(&mut window);
    shot(&mut window, "tool-picture");
    // One block more, in the corner.
    let blocks = window.get_by_label("Blocks of the picture").rect();
    window.drag_at(blocks.min + egui::vec2(3.0, 3.0));
    window.run_steps(1);
    window.drop_at(blocks.min + egui::vec2(3.0, 3.0));
    ready(&mut window);
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let logo = &scene.objects[2];
    assert_eq!((logo.name.as_str(), logo.report.components), ("logo", 2));
    let [width, depth, _] = logo.bounds.size();
    assert!(
        width > 24.0 && width < 26.0 && depth > 18.5,
        "{width} {depth}"
    );
}

#[test]
fn parts_are_combined_and_taken_apart_again() {
    let (folder, mut window, _) = new_project("Pieces");
    for _ in 0..2 {
        pick(&mut window, "Add", "Block");
        ready(&mut window);
        apply(&mut window);
    }
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(3);
    pick(&mut window, "Change shape", "Join them");
    ready(&mut window);
    shot(&mut window, "tool-join");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.objects.len(), 1);
    assert_eq!(scene.objects[0].report.components, 2);

    pick(&mut window, "Change shape", "Remove pieces");
    wait_for(&mut window, "2 separate pieces");
    window.get_by_label("Untick the pieces you don't want.");
    click(&mut window, "Keep only the largest");
    ready(&mut window);
    shot(&mut window, "tool-pieces");
    click(&mut window, "Cancel");

    pick(&mut window, "Change shape", "Split into pieces");
    ready(&mut window);
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.objects.len(), 2);

    // One part cut out of the other. The one that's cut can be changed in the list.
    press(&mut window, "Block");
    set_number(&mut window, "Size X", "10");
    let (_, scene) = saved(folder.path());
    let other = scene.objects[1].bounds;
    let middle = [0, 1].map(|axis| f64::midpoint(other.min[axis], other.max[axis]));
    set_number(&mut window, "Position X", &middle[0].to_string());
    set_number(&mut window, "Position Y", &middle[1].to_string());
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(3);
    pick(&mut window, "Change shape", "Cut one out of another");
    // The small one is inside the other.
    wait_for(&mut window, "nothing would be left");
    window.get_by_role(Role::ComboBox).click();
    window.run_steps(3);
    let found = window.get_all_by_label("Block (2)");
    found.last().unwrap().click();
    window.run_steps(3);
    ready(&mut window);
    shot(&mut window, "tool-subtract");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.objects.len(), 1);
    assert_eq!(scene.objects[0].name, "Block (2)");
    near(scene.objects[0].report.volume.unwrap(), 8000.0 - 1000.0);

    // With both of them kept, one fits the other exactly. That's no overlap.
    click(&mut window, "Undo");
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(3);
    pick(&mut window, "Change shape", "Cut one out of another");
    window.get_by_role(Role::ComboBox).click();
    window.run_steps(3);
    let found = window.get_all_by_label("Block (2)");
    found.last().unwrap().click();
    window.run_steps(3);
    click(&mut window, "Keep the other parts too");
    ready(&mut window);
    apply(&mut window);
    assert_eq!(saved(folder.path()).1.objects.len(), 2);
    click(&mut window, "Check");
    wait_until(&mut window, |window| {
        window.query_by_label("Looking it over…").is_none()
    });
    window.get_by_label("1 thing to look at.");
    let touch = window.query_by_label_contains(" touch.");
    assert!(touch.is_some());
    shot(&mut window, "checks-inlay");
}

/// A row of dots, as text. The list only draws the rows in sight.
#[test]
fn many_pieces_can_be_looked_through() {
    let (folder, mut window, _) = new_project("Dots");
    pick(&mut window, "Add", "Text");
    type_into(&mut window, "Text", &".".repeat(30));
    ready(&mut window);
    apply(&mut window);
    pick(&mut window, "Change shape", "Remove pieces");
    wait_for(&mut window, "30 separate pieces");
    assert!(window.query_by_label_contains("30: ").is_none());
    window.get_by_label_contains("1: 2.9 × 2.9 × 2.0 mm");
    for _ in 0..12 {
        let row = window.query_all_by_label_contains(" × 2.0 mm").next();
        row.unwrap().scroll_down();
        window.run_steps(3);
    }
    window.get_by_label_contains("30: ").click();
    window.run_steps(3);
    ready(&mut window);
    shot(&mut window, "tool-many-pieces");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    assert_eq!(scene.objects[0].report.components, 29);
}

/// Scans often come with hundreds of specks around the part.
#[test]
fn only_the_largest_piece_can_be_kept() {
    let cube = Mesh::from_stl(
        &std::fs::read(repository().join("rust/reference/inputs/cube-binary.stl")).unwrap(),
        studio_mesh::Unit::Millimetre,
    )
    .unwrap();
    let (mut corners, mut triangles) = (Vec::new(), Vec::new());
    for number in 0..300_u32 {
        // The large one is somewhere in the middle.
        let size = if number == 140 { 1.0 } else { 0.05 };
        let place = [number % 20, number / 20].map(|step| f64::from(step) * 40.0);
        let base = corners.len() as u32;
        corners.extend(cube.vertices().iter().map(|vertex| {
            let [x, y, z] = vertex.map(|value| f64::from(value) * size);
            [x + place[0], y + place[1], z]
        }));
        let moved = cube.triangles().iter();
        triangles.extend(moved.map(|triangle| triangle.map(|corner| corner + base)));
    }
    let scan = tempfile::tempdir().unwrap();
    let path = scan.path().join("scan.stl");
    std::fs::write(&path, Mesh::new(&corners, &triangles).unwrap().to_stl()).unwrap();

    let (folder, mut window, _) = with_file(&path);
    press(&mut window, "scan");
    pick(&mut window, "Change shape", "Remove pieces");
    wait_for(&mut window, "300 separate pieces");
    click(&mut window, "Keep only the largest");
    ready(&mut window);
    shot(&mut window, "tool-largest-piece");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let report = &scene.objects[0].report;
    assert_eq!(
        (report.components, report.volume),
        (1, cube.report().volume)
    );
}

#[test]
fn meshes_are_repaired_and_simplified() {
    let (folder, mut window, _) = with_model("ball-damaged.stl");
    press(&mut window, "ball-damaged");
    pick(&mut window, "Change shape", "Repair");
    // It has a stray triangle next to it.
    set_number(&mut window, "Smallest piece", "4");
    ready(&mut window);
    shot(&mut window, "tool-repair");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let report = &scene.objects[0].report;
    assert!(report.volume.is_some(), "{report:?}");
    let before = report.triangles;
    // There's nothing left to repair, so there's nothing to save.
    pick(&mut window, "Change shape", "Repair");
    ready(&mut window);
    window.get_by_label("Nothing needed repairing.");
    window.get_by_label("Apply").click();
    window.run_steps(6);
    click(&mut window, "Cancel");

    pick(&mut window, "Change shape", "Simplify");
    // The ball is rough already, so there's nothing to gain at first.
    ready(&mut window);
    window.get_by_label_contains("It can't get simpler");
    set_number(&mut window, "Difference", "2");
    ready(&mut window);
    apply(&mut window);
    let (version, scene) = saved(folder.path());
    assert_eq!(version, 3);
    assert!(scene.objects[0].report.triangles < before / 2);
}

#[test]
fn a_file_that_arrives_meanwhile_does_not_get_in_the_way() {
    let (folder, mut window, picked) = with_model("cube-binary.stl");
    *picked.lock().unwrap() =
        Some(repository().join("rust/reference/inputs/solid-bounds-cylinder.step"));
    click(&mut window, "Import here");
    press(&mut window, "cube-binary");
    pick(&mut window, "Change shape", "Cut in two");
    wait_until(&mut window, |window| {
        window.query_by_label("Version 2").is_some()
    });
    ready(&mut window);
    apply(&mut window);
    let (version, scene) = saved(folder.path());
    assert_eq!((version, scene.objects.len()), (3, 3));
}
