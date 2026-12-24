//! Filaments and painting, the way a person would do it.

mod common;

use common::*;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::kittest::Queryable as _;
use studio_scene::Force;

fn ready(window: &mut Window) {
    window.run_steps(3);
    wait_until(window, |window| {
        window
            .query_by_label("The view shows how it would be.")
            .is_some()
            && window.query_by_label("Trying it out…").is_none()
            && window.query_by_label("Getting the brush ready…").is_none()
    });
}

fn apply(window: &mut Window) {
    click(window, "Apply");
    wait_until(window, |window| window.query_by_label("Apply").is_none());
    window.run_steps(2);
}

fn pick(window: &mut Window, menu: &str, item: &str) {
    click(window, menu);
    let found = window.get_all_by_role_and_label(Role::Button, item).next();
    found.unwrap().click();
    window.run_steps(4);
}

/// Types into a box that isn't for numbers.
fn write(window: &mut Window, label: &str, text: &str) {
    type_into(window, label, text);
}

/// Adds filaments through the dialog. The first one is there already.
fn add_filaments(window: &mut Window, more: &[(&str, &str)]) {
    click(window, "Change filaments");
    for (number, (material, name)) in more.iter().enumerate() {
        click(window, "Add filament");
        write(window, &format!("Material {}", number + 2), material);
        write(window, &format!("Name {}", number + 2), name);
    }
}

fn start_painting(window: &mut Window) {
    click(window, "Paint");
    wait_until(window, |window| {
        window.query_by_label("Getting the brush ready…").is_none()
    });
}

/// Drags in small steps, as a hand would.
fn drag(window: &mut Window, from: egui::Pos2, to: egui::Pos2) {
    drag_in(window, 6, from, to);
}

fn drag_in(window: &mut Window, steps: u16, from: egui::Pos2, to: egui::Pos2) {
    window.event(egui::Event::PointerMoved(from));
    window.run_steps(1);
    hold(window, from, true);
    for step in 1..=steps {
        let at = from.lerp(to, f32::from(step) / f32::from(steps));
        window.event(egui::Event::PointerMoved(at));
        window.run_steps(1);
    }
    hold(window, to, false);
    window.run_steps(2);
}

#[test]
fn filaments_are_added_changed_and_given_to_parts() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    add_filaments(&mut window, &[("PETG", "Sky"), ("PLA Silk", "")]);
    shot(&mut window, "filaments");
    click(&mut window, "Save");
    let (version, scene) = saved(folder.path());
    assert_eq!((version, scene.filaments.len()), (2, 3));
    let sky = &scene.filaments[1];
    assert_eq!(
        (sky.material.as_str(), sky.name.as_deref()),
        ("PETG", Some("Sky"))
    );
    assert_eq!(scene.filaments[2].name, None);
    // New ones look different from each other.
    assert_ne!(scene.filaments[1].colour, scene.filaments[2].colour);

    click(&mut window, "Sky (PETG)");
    let (version, scene) = saved(folder.path());
    assert_eq!((version, scene.objects[0].filament), (3, Some(2)));
    shot(&mut window, "filament-given");
    // Clicking the same one again isn't a change.
    click(&mut window, "Sky (PETG)");
    assert_eq!(saved(folder.path()).0, 3);

    // The one that's used can't go. Its new name shows up everywhere.
    click(&mut window, "Change filaments");
    window.get_by_label("Remove filament 2").click();
    window.run_steps(3);
    write(&mut window, "Name 2", "Night");
    click(&mut window, "Remove filament 3");
    click(&mut window, "Save");
    let (version, scene) = saved(folder.path());
    let names: Vec<_> = scene.filaments.iter().map(|f| f.name.as_deref()).collect();
    assert_eq!((version, names), (4, vec![None, Some("Night")]));
    window.get_by_label("Night (PETG)");
    // Saving without a change adds no version.
    click(&mut window, "Change filaments");
    click(&mut window, "Save");
    assert_eq!(saved(folder.path()).0, 4);
    click(&mut window, "Not chosen yet");
    assert_eq!(saved(folder.path()).1.objects[0].filament, None);
}

#[test]
fn a_part_is_painted_with_a_brush() {
    let (folder, mut window, _) = with_model("ball-damaged.stl");
    press(&mut window, "ball-damaged");
    add_filaments(&mut window, &[("PLA", "Red")]);
    click(&mut window, "Save");
    let start = saved(folder.path()).0;
    click(&mut window, "From above");
    start_painting(&mut window);
    window.get_by_label("Paint on the part to start.");
    click(&mut window, "Red (PLA)");
    set_number(&mut window, "Brush size", "3");
    let at = middle(&window);
    drag(
        &mut window,
        at - egui::vec2(120.0, 0.0),
        at + egui::vec2(120.0, 0.0),
    );
    ready(&mut window);
    shot(&mut window, "paint-brush");
    assert_eq!(saved(folder.path()).0, start, "nothing is saved yet");
    let stripe = painted(&window);
    assert!(stripe > 6 && stripe < 80, "{stripe}");

    // Another stroke, and back.
    drag(
        &mut window,
        at - egui::vec2(0.0, 80.0),
        at + egui::vec2(0.0, 80.0),
    );
    assert!(painted(&window) > stripe);
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::Z]);
    window.run_steps(3);
    assert_eq!(painted(&window), stripe);

    // Dragging beside the part turns the view instead.
    let corner = window.get_by_label("3D view").rect().min + egui::vec2(12.0, 12.0);
    drag(&mut window, corner, corner + egui::vec2(30.0, 6.0));
    assert_eq!(painted(&window), stripe);
    apply(&mut window);
    let (version, scene) = saved(folder.path());
    assert_eq!(version, start + 1);
    let object = &scene.objects[0];
    assert_eq!(object.face_filaments.len(), stripe);
    assert!(object.face_filaments.values().all(|id| *id == 2));

    // Supports are a layer of their own.
    start_painting(&mut window);
    click(&mut window, "Supports");
    click(&mut window, "Not here");
    click(&mut window, "Area");
    click(&mut window, "From above");
    click_at(&mut window, at);
    ready(&mut window);
    shot(&mut window, "paint-supports");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let object = &scene.objects[0];
    assert_eq!(object.face_filaments.len(), stripe);
    assert!(object.support_paint.len() > 5);
    assert!(
        object
            .support_paint
            .values()
            .all(|force| *force == Force::Block)
    );

    // Erasing takes the paint off again.
    start_painting(&mut window);
    click(&mut window, "Erase");
    click(&mut window, "Piece");
    click_at(&mut window, at);
    ready(&mut window);
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    assert!(scene.objects[0].face_filaments.is_empty());
    assert!(!scene.objects[0].support_paint.is_empty());
}

#[test]
fn a_quick_stroke_covers_as_much_as_a_slow_one() {
    let (folder, mut window, _) = with_model("ball-damaged.stl");
    press(&mut window, "ball-damaged");
    add_filaments(&mut window, &[("PLA", "Red")]);
    click(&mut window, "Save");
    click(&mut window, "From above");
    // The ball is to the left of the middle. At its rim, a tenth of a pixel would decide what's
    // still on it, so the strokes stay away from there.
    let ball = egui::vec2(-85.0, 0.0);
    let (level, slanted) = (egui::vec2(100.0, 0.0), egui::vec2(80.0, -45.0));
    for (way, size, across) in [
        ("Brush", "0.1", level),
        ("Brush", "0.1", slanted),
        ("Brush", "4", slanted),
        ("One", "", level),
    ] {
        let mut stroke = |steps: u16| {
            start_painting(&mut window);
            click(&mut window, "Red (PLA)");
            click(&mut window, way);
            if !size.is_empty() {
                set_number(&mut window, "Brush size", size);
            }
            let at = middle(&window) + ball;
            drag_in(&mut window, steps, at - across, at + across);
            ready(&mut window);
            apply(&mut window);
            let (_, mut scene) = saved(folder.path());
            click(&mut window, "Undo");
            let painted = scene.objects.remove(0).face_filaments;
            painted.into_keys().collect::<Vec<_>>()
        };
        let slow = stroke(100);
        assert!(slow.len() > 8, "{way} {size}: {slow:?}");
        assert_eq!(stroke(1), slow, "{way} {size} {across}");
    }
}

/// Seen from above, this is almost edge-on. One pixel to the next goes far down, but it's still the
/// same surface.
#[test]
fn a_quick_stroke_leaves_no_gaps_on_a_steep_slope() {
    let (mut corners, mut triangles) = (Vec::new(), Vec::new());
    for (x, y) in (0..=200).flat_map(|x| (0..=10).map(move |y| (x, y))) {
        let x = f64::from(x) * 0.05;
        corners.push([x, f64::from(y), 15.0 * x]);
    }
    for (x, y) in (0..200u32).flat_map(|x| (0..10u32).map(move |y| (x, y))) {
        let corner = |x: u32, y: u32| x * 11 + y;
        let [a, b, c, d] = [
            corner(x, y),
            corner(x + 1, y),
            corner(x + 1, y + 1),
            corner(x, y + 1),
        ];
        triangles.extend([[a, b, c], [a, c, d]]);
    }
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("slope.stl");
    let mesh = studio_mesh::Mesh::new(&corners, &triangles).unwrap();
    std::fs::write(&path, mesh.to_stl()).unwrap();
    let (folder, mut window, _) = with_file(&path);
    press(&mut window, "slope");
    click(&mut window, "From above");
    start_painting(&mut window);
    set_number(&mut window, "Brush size", "0.1");
    let at = middle(&window);
    drag_in(
        &mut window,
        1,
        at - egui::vec2(6.0, 0.0),
        at + egui::vec2(6.0, 0.0),
    );
    ready(&mut window);
    shot(&mut window, "paint-steep");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    // The stroke crosses a row of narrow strips, and has to cover each one on its way.
    let strips: Vec<_> = scene.objects[0]
        .face_filaments
        .keys()
        .map(|triangle| triangle / 20)
        .collect();
    let (first, last) = (strips[0], *strips.last().unwrap());
    assert!(last - first > 40, "{first} to {last}");
    let missing: Vec<_> = (first..=last)
        .filter(|strip| !strips.contains(strip))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

/// How many triangles the tool says are painted.
fn painted(window: &Window) -> usize {
    let texts = window.query_all_by_label_contains(" triangles");
    let mut numbers = texts.filter_map(|text| {
        let text = text.value()?;
        text.strip_suffix(" triangles")?.parse().ok()
    });
    numbers.next().expect("it says how many are painted")
}

/// The other part has many more triangles, and their numbers mean something else.
#[test]
fn a_stroke_over_another_part_only_paints_the_chosen_one() {
    let (folder, mut window, _) = with_model("overlapping-parts.3mf");
    // Two parts are called that. The first is a cube that reaches out from under a ball.
    let cube = window
        .get_all_by_role_and_label(Role::Button, "Object 1")
        .next();
    cube.unwrap().click();
    window.run_steps(4);
    click(&mut window, "From above");
    shot(&mut window, "paint-two-parts");
    start_painting(&mut window);
    set_number(&mut window, "Brush size", "2");
    // The cube shows on both sides of the ball.
    let place = |window: &Window, x: f32, y: f32| middle(window) + egui::vec2(x, y);
    let [left, ball, right] = [(-242.0, -16.0), (-194.0, 5.0), (-140.0, -5.0)];
    for steps in [1, 3, 40] {
        for (from, to) in [(left, right), (right, left), (ball, left), (left, ball)] {
            let from = place(&window, from.0, from.1);
            let to = place(&window, to.0, to.1);
            drag_in(&mut window, steps, from, to);
        }
    }
    ready(&mut window);
    assert!((1..=12).contains(&painted(&window)));
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let paint: Vec<_> = scene
        .objects
        .iter()
        .map(|o| o.face_filaments.len())
        .collect();
    assert!(paint[0] > 0 && paint[1..] == [0, 0], "{paint:?}");
}

#[test]
fn the_paint_tool_rests_when_nothing_happens() {
    let (_folder, mut window, _) = with_model("ball-damaged.stl");
    press(&mut window, "ball-damaged");
    start_painting(&mut window);
    let at = middle(&window) - egui::vec2(80.0, 0.0);
    for place in [at, at - egui::vec2(300.0, 200.0)] {
        window.event(egui::Event::PointerMoved(place));
        window.run_steps(5);
        assert!(
            window.harness.try_run().is_ok(),
            "it keeps drawing at {place}"
        );
    }
}

#[test]
fn strokes_can_be_taken_back_done_again_and_dropped() {
    let (folder, mut window, _) = with_model("ball-damaged.stl");
    press(&mut window, "ball-damaged");
    click(&mut window, "From above");
    start_painting(&mut window);
    set_number(&mut window, "Brush size", "3");
    let at = middle(&window) - egui::vec2(85.0, 0.0);
    let stroke = |window: &mut Window, down: f32| {
        let at = at + egui::vec2(0.0, down);
        drag(
            window,
            at - egui::vec2(60.0, 0.0),
            at + egui::vec2(60.0, 0.0),
        );
        painted(window)
    };
    let one = stroke(&mut window, -40.0);
    let two = stroke(&mut window, 50.0);
    assert!(two > one && one > 0);
    let command = egui::Modifiers::COMMAND;
    let keys = |window: &mut Window, modifiers, key| {
        window.key_combination_modifiers(modifiers, &[key]);
        window.run_steps(3);
        painted(window)
    };
    assert_eq!(keys(&mut window, command, egui::Key::Z), one);
    assert_eq!(keys(&mut window, command, egui::Key::Y), two);
    assert_eq!(keys(&mut window, command, egui::Key::Z), one);
    let shifted = command | egui::Modifiers::SHIFT;
    assert_eq!(keys(&mut window, shifted, egui::Key::Z), two);
    click(&mut window, "Undo stroke");
    click(&mut window, "Redo stroke");
    assert_eq!(painted(&window), two);

    // In a box, the same keys are about what's typed there.
    window
        .get_by_role_and_label(Role::SpinButton, "Brush size")
        .focus();
    window.run_steps(2);
    assert_eq!(keys(&mut window, command, egui::Key::Z), two);
    window.key_press(egui::Key::Escape);
    window.run_steps(3);

    // Escape while painting only lets go of that stroke.
    window.event(egui::Event::PointerMoved(at));
    window.run_steps(1);
    hold(&mut window, at, true);
    window.event(egui::Event::PointerMoved(at + egui::vec2(30.0, 90.0)));
    window.run_steps(2);
    assert!(painted(&window) > two);
    window.key_press(egui::Key::Escape);
    window.run_steps(2);
    assert_eq!(painted(&window), two);
    window.event(egui::Event::PointerMoved(at + egui::vec2(-30.0, 90.0)));
    window.run_steps(2);
    hold(&mut window, at + egui::vec2(-30.0, 90.0), false);
    assert_eq!(
        painted(&window),
        two,
        "it stays dropped until the button is up"
    );

    // Leaving asks first, whichever way.
    let gone = "isn't saved yet";
    window.key_press(egui::Key::Escape);
    window.run_steps(3);
    window.get_by_label_contains(gone);
    shot(&mut window, "paint-leaving");
    click(&mut window, "Keep working");
    assert!(window.query_by_label_contains(gone).is_none());
    for way in ["Cancel", "Back to library", "Library"] {
        window.get_by_label(way).click();
        window.run_steps(4);
        window.get_by_label_contains(gone);
        assert_eq!(painted(&window), two);
        click(&mut window, "Keep working");
    }
    click(&mut window, "Cancel");
    click(&mut window, "Throw it away");
    assert!(window.query_by_label("Apply").is_none());
    assert_eq!(saved(folder.path()).0, 1);
    // Without paint there's nothing to ask.
    start_painting(&mut window);
    click(&mut window, "Cancel");
    assert!(window.query_by_label("Apply").is_none());
}

/// Draws once, and gives back what the app wants the system to do with the window.
fn step(window: &mut Window) -> Vec<egui::ViewportCommand> {
    window.run_steps(1);
    let output = &window.output().viewport_output[&egui::ViewportId::ROOT];
    output.commands.clone()
}

/// What the system does when somebody closes the window.
fn close(window: &mut Window, minimized: bool) -> Vec<egui::ViewportCommand> {
    let viewports = &mut window.input_mut().viewports;
    let info = viewports.entry(egui::ViewportId::ROOT).or_default();
    info.events.push(egui::ViewportEvent::Close);
    info.minimized = Some(minimized);
    let commands = step(window);
    let viewports = &mut window.input_mut().viewports;
    let info = viewports.entry(egui::ViewportId::ROOT).or_default();
    info.minimized = Some(false);
    window.run_steps(2);
    commands
}

#[test]
fn unsaved_paint_is_not_lost_by_closing_the_window() {
    use egui::ViewportCommand as Command;
    let (folder, mut window, _) = with_model("ball-damaged.stl");
    press(&mut window, "ball-damaged");
    click(&mut window, "From above");
    start_painting(&mut window);
    assert_eq!(close(&mut window, false), [], "there's nothing to lose yet");
    let paint = |window: &mut Window| {
        let at = middle(window) - egui::vec2(85.0, 0.0);
        let along = egui::vec2(60.0, 0.0);
        drag(window, at - along, at + along);
        assert!(painted(window) > 0);
    };
    let gone = "isn't saved yet";
    paint(&mut window);
    assert_eq!(close(&mut window, false), [Command::CancelClose]);
    window.get_by_label_contains(gone);
    click(&mut window, "Keep working");
    assert!(window.query_by_label_contains(gone).is_none() && painted(&window) > 0);

    // Minimized, nobody would see the question.
    let commands = close(&mut window, true);
    let shown = [
        Command::CancelClose,
        Command::Minimized(false),
        Command::Focus,
    ];
    assert_eq!(commands, shown);
    window.get_by_label("Throw it away").click();
    // Now it goes on with what was wanted.
    let commands: Vec<_> = (0..4).flat_map(|_| step(&mut window)).collect();
    assert_eq!(commands, [Command::Close]);
    assert_eq!(close(&mut window, false), []);

    // The same for another page. After "Keep working" that's forgotten.
    start_painting(&mut window);
    paint(&mut window);
    window.get_by_label("Library").click();
    window.run_steps(4);
    click(&mut window, "Keep working");
    click(&mut window, "Cancel");
    click(&mut window, "Throw it away");
    window.get_by_label("Back to library");
    start_painting(&mut window);
    paint(&mut window);
    click(&mut window, "Back to library");
    click(&mut window, "Throw it away");
    window.get_by_label("Import model");
    assert_eq!(saved(folder.path()).0, 1);
}

#[test]
fn a_mistake_in_the_filaments_keeps_what_was_typed() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    add_filaments(&mut window, &[("PETG", "Sky"), ("x", "No material")]);
    window
        .get_by_role_and_label(Role::TextInput, "Material 3")
        .focus();
    window.run_steps(2);
    window.key_press(egui::Key::End);
    window.key_press(egui::Key::Backspace);
    window.run_steps(2);
    click(&mut window, "Save");
    window.get_by_label_contains("The material needs");
    shot(&mut window, "filaments-mistake");
    assert_eq!(saved(folder.path()).0, 1);
    write(&mut window, "Material 3", "TPU");
    click(&mut window, "Save");
    let (version, scene) = saved(folder.path());
    let materials: Vec<_> = scene
        .filaments
        .iter()
        .map(|f| f.material.as_str())
        .collect();
    assert_eq!((version, materials), (2, vec!["PLA", "PETG", "TPU"]));
}

#[test]
fn lost_paint_is_pointed_out_until_that_is_fine() {
    let (folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    click(&mut window, "From above");
    start_painting(&mut window);
    click(&mut window, "Area");
    let at = middle(&window);
    click_at(&mut window, at);
    ready(&mut window);
    apply(&mut window);
    assert_eq!(saved(folder.path()).1.objects[0].face_filaments.len(), 2);
    pick(&mut window, "Change shape", "Cut in two");
    ready(&mut window);
    window.get_by_label_contains("Paint on 2 triangles was lost");
    apply(&mut window);
    press(&mut window, "cube-binary");
    window.get_by_label("That's fine").scroll_to_me();
    window.run_steps(3);
    shot(&mut window, "lost-paint");
    click(&mut window, "That's fine");
    let (_, scene) = saved(folder.path());
    let lost: Vec<_> = scene.objects.iter().map(|o| o.lost_paint.total()).collect();
    assert_eq!(lost, [0, 2]);
    assert!(window.query_by_label("That's fine").is_none());
}

#[test]
fn colours_and_pictures_from_a_file_become_filaments() {
    let (folder, mut window, _) = with_model("textured.glb");
    shot(&mut window, "picture-on-a-part");
    press(&mut window, "Mirrored");
    add_filaments(
        &mut window,
        &[("PLA", "One"), ("PLA", "Two"), ("PETG", "Other")],
    );
    click(&mut window, "Save");
    click(&mut window, "From picture");
    // A filament of another material isn't ticked to begin with.
    ready(&mut window);
    window.get_by_label_contains("triangles got a filament from the picture");
    shot(&mut window, "from-picture");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let mirrored = scene.objects.iter().find(|o| o.name == "Mirrored").unwrap();
    assert!(mirrored.face_filaments.len() > 20);
    assert!(mirrored.face_filaments.values().all(|id| *id != 4));

    click(&mut window, "Match colours");
    ready(&mut window);
    let tick = window.get_by_role_and_label(Role::CheckBox, "Other (PETG)");
    assert!(tick.rect().is_positive());
    click(&mut window, "Use One (PLA)");
    click(&mut window, "Use Two (PLA)");
    ready(&mut window);
    shot(&mut window, "match-colours");
    apply(&mut window);
    let (_, scene) = saved(folder.path());
    let mirrored = scene.objects.iter().find(|o| o.name == "Mirrored").unwrap();
    assert!(mirrored.face_filaments.values().all(|id| *id == 1));
}
