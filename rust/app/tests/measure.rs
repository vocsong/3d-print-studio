//! Measuring by clicking on parts, the way a person would.

mod common;

use common::*;
use eframe::egui::{self, vec2};
use egui_kittest::kittest::Queryable as _;
use studio_cad::Solid;
use studio_mesh::Mesh;
use studio_reference::repository;

/// Clicks in the view, this far from its middle, and waits for the numbers.
fn click_view(window: &mut Window, x: f32, y: f32) {
    let at = middle(window) + vec2(x, y);
    click_at(window, at);
    wait_until(window, |window| {
        window.query_by_label("Working it out…").is_none()
    });
}

fn says(window: &Window, text: &str) -> bool {
    window.query_by_label_contains(text).is_some()
}

/// Looks for a corner from the middle of the view outwards, and clicks a little beside it. Returns
/// how far away that was.
fn click_corner(window: &mut Window, right: f32, down: f32) -> [f32; 2] {
    for step in 20..100 {
        let [x, y] = [right, down].map(|way| way * 4.0 * step as f32);
        click_view(window, x, y);
        if says(window, "1. A corner of") {
            return [x, y];
        }
        click(window, "Start again");
    }
    panic!("there's no corner");
}

#[test]
fn two_clicks_say_how_far_apart_they_are() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    click(&mut window, "Keep the proportions");
    set_number(&mut window, "Size X", "20");
    set_number(&mut window, "Size Y", "30");
    set_number(&mut window, "Size Z", "10");
    set_number(&mut window, "Position X", "100");
    set_number(&mut window, "Position Y", "100");
    click(&mut window, "Fit");
    click(&mut window, "From above");
    let version = saved(folder.path()).0;
    click(&mut window, "Measure");
    window.get_by_label_contains("Click a place to see what's there.");
    shot(&mut window, "measure-start");

    // In the middle there's only the top.
    click_view(&mut window, 6.0, 6.0);
    shot(&mut window, "measure-side");
    window.get_by_label("1. On cube-binary");
    window.get_by_label("Flat, faces up");
    window.get_by_label("600.00 mm²");
    window.get_by_label("20.00 × 30.00 × 10.00 mm");
    click(&mut window, "Start again");

    // From one corner to the one across.
    let [x, y] = click_corner(&mut window, -0.55, -0.83);
    shot(&mut window, "measure-corner");
    window.get_by_label("90.00, 115.00, 10.00");
    click_view(&mut window, -x, -y);
    window.get_by_label("2. A corner of cube-binary");
    window.get_by_label("110.00, 85.00, 10.00");
    window.get_by_label("36.06 mm");
    window.get_by_label("20.00 across, 30.00 deep, 0.00 up");
    window.get_by_label("The sides are level.");
    shot(&mut window, "measure-corners");
    // The third click starts over.
    click_view(&mut window, 10.0, 0.0);
    assert!(says(&window, "1. On") && !says(&window, "2. "));

    // Dragging turns the view and nothing else.
    let at = middle(&window);
    hold(&mut window, at, true);
    window.event(egui::Event::PointerMoved(at + vec2(60.0, -90.0)));
    window.run_steps(2);
    hold(&mut window, at + vec2(60.0, -90.0), false);
    assert_eq!(saved(folder.path()).0, version, "nothing moved");

    // Escape first takes back the places, and then closes it.
    assert!(says(&window, "1. On"));
    window.key_press(egui::Key::Escape);
    window.run_steps(3);
    assert!(!says(&window, "1. On") && says(&window, "Click a place"));
    window.key_press(egui::Key::Escape);
    window.run_steps(3);
    assert!(!says(&window, "Click a place"));
}

/// The numbers in the card. Those in the rest of the page have other names.
fn fact(window: &Window, name: &str) -> String {
    let named = window.query_all_by_label(name).map(|label| label.rect());
    let names: Vec<_> = named.collect();
    let labels = window.query_all_by_role(egui::accesskit::Role::Label);
    let beside = labels.filter(|label| {
        let place = label.rect();
        names.iter().any(|name| {
            (name.center().y - place.center().y).abs() < 3.0 && place.left() > name.right()
        })
    });
    let mut texts = beside.filter_map(|label| label.value());
    texts.next().unwrap_or_else(|| panic!("{name} isn't there"))
}

#[test]
fn exact_shapes_give_exact_numbers() {
    let cylinder = repository().join("rust/reference/inputs/solid-bounds-cylinder.step");
    let (_folder, mut window, _) = with_file(&cylinder);
    click(&mut window, "Measure");
    click_view(&mut window, 0.0, 60.0);
    shot(&mut window, "measure-rod");
    window.get_by_label("Exact, from the CAD shape.");
    assert_eq!(fact(&window, "Side"), "Round");
    assert_eq!(fact(&window, "Across"), "40.000 mm");
    assert_eq!(fact(&window, "Length"), "35.000 mm");
    assert_eq!(fact(&window, "Area"), "4398.23 mm²");
    assert_eq!(fact(&window, "Whole part"), "40.000 × 40.000 × 35.000 mm");
    click(&mut window, "Start again");
    click(&mut window, "From above");
    click_view(&mut window, 30.0, 0.0);
    assert_eq!(fact(&window, "Side"), "Flat, faces up");
    // The triangles say 1,251.93.
    assert_eq!(fact(&window, "Area"), "1256.64 mm²");

    // Stretched it isn't round any more, and there's nothing exact to say.
    click(&mut window, "Close");
    press(&mut window, "Solid 1");
    click(&mut window, "Keep the proportions");
    set_number(&mut window, "Size X", "60");
    click(&mut window, "Measure");
    click_view(&mut window, 0.0, 0.0);
    window.get_by_label_contains("Not exact. It's stretched");
    assert_eq!(fact(&window, "Side"), "Flat, faces up");
    shot(&mut window, "measure-stretched");
}

#[test]
fn holes_are_measured_from_middle_to_middle() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _) = open(folder.path());
    window.run_steps(3);
    click(&mut window, "New project");
    type_into(&mut window, "Project name", "Plate");
    click(&mut window, "Create");
    click(&mut window, "Add");
    click(&mut window, "Mounting plate");
    set_number(&mut window, "Thickness", "12");
    set_number(&mut window, "Hole", "8");
    wait_until(&mut window, |window| {
        window.query_by_label("Apply").is_some()
    });
    window.run_steps(30);
    click(&mut window, "Apply");
    wait_until(&mut window, |window| {
        window.query_by_label("Apply").is_none()
    });
    click(&mut window, "Fit");
    click(&mut window, "From above");
    // Tilted a little, so the walls of the holes show.
    let at = middle(&window);
    hold(&mut window, at, true);
    window.event(egui::Event::PointerMoved(at - vec2(0.0, 60.0)));
    window.run_steps(2);
    hold(&mut window, at - vec2(0.0, 60.0), false);
    click(&mut window, "Measure");
    shot(&mut window, "measure-holes-start");
    let mut holes = Vec::new();
    'search: for down in (-200..200).step_by(12) {
        for right in (-300..300).step_by(12) {
            click_view(&mut window, right as f32, down as f32);
            if says(&window, "Round hole") {
                holes.push((right as f32, down as f32));
                click(&mut window, "Start again");
                let far = |(x, y): &(f32, f32)| (x - holes[0].0).hypot(y - holes[0].1);
                if holes.iter().any(|hole| far(hole) > 100.0) {
                    break 'search;
                }
            }
            if says(&window, "Start again") {
                click(&mut window, "Start again");
            }
        }
    }
    let (first, last) = (holes[0], holes[holes.len() - 1]);
    click_view(&mut window, first.0, first.1);
    assert_eq!(fact(&window, "Across"), "8.000 mm");
    assert_eq!(fact(&window, "Depth"), "12.000 mm");
    click_view(&mut window, last.0, last.1);
    shot(&mut window, "measure-holes");
    window.get_by_label("Their middles are 28.000 mm apart.");
}

#[test]
fn a_change_clears_what_was_measured() {
    let (_folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    click(&mut window, "Measure");
    click_view(&mut window, 0.0, 0.0);
    assert!(says(&window, "1. "));
    set_number(&mut window, "Position X", "-3");
    assert!(!says(&window, "1. ") && says(&window, "Click a place"));
    // Now it's partly beside the bed. Both the part and the checks say so.
    window.get_by_label("It isn't completely over the bed.");
    click(&mut window, "Check");
    assert!(!says(&window, "Click a place"));
    wait_until(&mut window, |window| !says(window, "Looking it over…"));
    window.get_by_label("cube-binary: it isn't completely over the bed.");
    shot(&mut window, "checks-beside");
    click(&mut window, "Measure");
    assert!(!says(&window, "Checks of"));
    // Another plate has other parts.
    click(&mut window, "Add plate");
    assert!(!says(&window, "Click a place"));
}

#[test]
fn a_shallow_groove_isnt_a_hole() {
    // Less than half a millimetre deep, so it's only a small part of a large circle.
    let block = Solid::cuboid([40.0, 30.0, 10.0]).unwrap();
    let tool = Solid::cylinder([20.0, -1.0, 39.54], [0.0, 32.0, 0.0], 30.0).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("groove.step");
    std::fs::write(&path, block.cut(&tool).unwrap().to_step().unwrap()).unwrap();
    let (_library, mut window, _) = with_file(&path);
    click(&mut window, "From above");
    click(&mut window, "Measure");
    click_view(&mut window, 0.0, 0.0);
    shot(&mut window, "measure-groove");
    window.get_by_label("Exact, from the CAD shape.");
    assert_eq!(fact(&window, "Side"), "Rounded inwards");
    assert_eq!(fact(&window, "Radius"), "30.000 mm");
    assert_eq!(fact(&window, "Length"), "30.000 mm");
    assert!(!says(&window, "Across"));
}

#[test]
fn a_rod_whose_faces_look_inwards_is_still_a_rod() {
    let cylinder = Solid::cylinder([0.0; 3], [0.0, 0.0, 30.0], 10.0).unwrap();
    let mesh = cylinder.mesh().unwrap();
    let turned = mesh
        .triangles
        .iter()
        .map(|t| [t[2], t[1], t[0]].map(|corner| corner as u32));
    let mesh = Mesh::new(&mesh.vertices, &turned.collect::<Vec<_>>()).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("inwards.stl");
    std::fs::write(&path, mesh.to_stl()).unwrap();
    let (_library, mut window, _) = with_file(&path);
    click(&mut window, "Measure");
    click_view(&mut window, 0.0, 60.0);
    assert_eq!(fact(&window, "Side"), "Round");
    assert_eq!(fact(&window, "Across"), "20.00 mm");
    click(&mut window, "Start again");
    click(&mut window, "From above");
    click_view(&mut window, 0.0, 0.0);
    assert_eq!(fact(&window, "Side"), "Flat, faces up");
}

#[test]
fn no_key_deletes_a_part_while_measuring() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    let version = saved(folder.path()).0;
    click(&mut window, "Measure");
    for key in [egui::Key::Delete, egui::Key::Backspace] {
        window.key_press(key);
        window.run_steps(4);
    }
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::D]);
    window.run_steps(4);
    assert_eq!(saved(folder.path()).0, version);
    // Afterwards it does what it always does.
    click(&mut window, "Close");
    window.key_press(egui::Key::Delete);
    window.run_steps(4);
    let (after, scene) = saved(folder.path());
    assert_eq!((after, scene.objects.len()), (version + 1, 0));
}
