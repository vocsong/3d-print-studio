//! Looking a plate over before printing, the way a person would.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use studio_mesh::{Combine, Mesh, Transform, Unit};

fn check(window: &mut Window) {
    click(window, "Check");
    wait_until(window, |window| {
        window.query_by_label("Looking it over…").is_none()
    });
}

fn check_again(window: &mut Window) {
    click(window, "Check again");
    wait_until(window, |window| {
        window.query_by_label("Looking it over…").is_none()
    });
}

/// Picks a part in the list, which may have scrolled away.
fn pick(window: &mut Window, part: &str) {
    let row = window.get_by_role_and_label(Role::Button, part);
    row.scroll_to_me();
    window.run_steps(8);
    press(window, part);
}

fn number(window: &Window, name: &str) -> f64 {
    let number = window.get_by_role_and_label(Role::SpinButton, name);
    number.accesskit_node().numeric_value().unwrap()
}

#[test]
fn what_is_found_is_listed_and_shown() {
    let (_folder, mut window, _) = with_model("overlapping-parts.3mf");
    check(&mut window);
    window.get_by_label("Object 1 and Object 2 overlap.");
    // They start at -7 and -1.5 mm. The higher one reaches into the other, so it isn't in the air.
    window.get_by_label("Object 1: it isn't completely over the bed.");
    window.get_by_label("3 things to look at.");
    shot(&mut window, "checks");
    click(&mut window, "Object 1 and Object 2 overlap.");
    // Both are picked, to do something about it.
    window.get_by_label("2 objects picked");
    shot(&mut window, "checks-overlap");

    // Moved together they still overlap. Until that's checked it doesn't claim to know.
    set_number(&mut window, "Position X", "60");
    window.get_by_label("Something changed since.");
    assert!(
        window
            .query_by_label("Object 1 and Object 2 overlap.")
            .is_none()
    );
    check_again(&mut window);
    shot(&mut window, "checks-again");
    window.get_by_label("Object 1 and Object 2 overlap.");
    click(&mut window, "Close");
    assert!(
        window
            .query_by_label_contains("things to look at")
            .is_none()
    );
}

#[test]
fn thin_walls_and_loose_ends_are_found_where_they_are() {
    for (model, finds, name) in [
        (
            "thin-rib.stl",
            &["thin-rib has a wall or rib under 0.42 mm between 0.3 and 7.7 mm up."][..],
            "checks-rib",
        ),
        (
            "pieces-one-raised.stl",
            &["1 of 2 pieces of pieces-one-raised start above the bed."],
            "checks-raised",
        ),
        (
            "pieces-crossing.stl",
            &["The surface of pieces-crossing goes through itself in one place."],
            "checks-crossing",
        ),
    ] {
        let (_folder, mut window, _) = with_model(model);
        check(&mut window);
        for find in finds {
            window.get_by_label(find);
        }
        // It's not listed again in other words.
        let raised = window.query_all_by_label_contains("in the air").count();
        assert_eq!(raised, 0, "{model}");
        click(&mut window, finds[0]);
        shot(&mut window, name);
    }
}

#[test]
fn a_sound_part_gets_no_remarks() {
    let (_folder, mut window, _) = with_model("cube-binary.stl");
    check(&mut window);
    window.get_by_label("Nothing found. That's no promise that it prints well.");
    // Another plate has other parts.
    click(&mut window, "Add plate");
    assert!(window.query_by_label_contains("Nothing found.").is_none());
    assert!(window.query_by_label("Check").is_none(), "it's empty");
}

/// Every find in the list, as it's shown.
fn found(window: &Window, about: &str) -> Vec<String> {
    let labels = window.query_all_by_label_contains(about);
    let labels = labels.filter_map(|label| label.accesskit_node().label());
    labels.filter(|text| text.ends_with('.')).collect()
}

/// Opens a project made from this shape, in the middle of the bed.
fn with_shape(name: &str, mesh: &Mesh) -> (tempfile::TempDir, Window) {
    let folder = tempfile::tempdir().unwrap();
    let on = [
        [1.0, 0.0, 0.0, 100.0],
        [0.0, 1.0, 0.0, 100.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    let mesh = mesh.placed(&Transform::new(on).unwrap()).unwrap();
    let path = folder.path().join(format!("{name}.stl"));
    std::fs::write(&path, mesh.to_stl()).unwrap();
    let (library, window, _) = with_file(&path);
    (library, window)
}

fn block([x, y, z]: [f64; 3], [width, depth, height]: [f64; 3]) -> Mesh {
    let corner = |n: u32| {
        let part = |bit: u32, from: f64, size: f64| from + f64::from(n >> bit & 1) * size;
        [part(0, x, width), part(1, y, depth), part(2, z, height)]
    };
    let sides = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let triangles = sides
        .iter()
        .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]);
    let corners: Vec<_> = (0..8).map(corner).collect();
    Mesh::new(&corners, &triangles.collect::<Vec<_>>()).unwrap()
}

/// A cap of 60 × 20 × 5 mm on a foot of 10 × 20 × 20 mm.
fn tee() -> Mesh {
    let foot = block([25.0, 0.0, 0.0], [10.0, 20.0, 20.5]);
    let cap = block([0.0, 0.0, 20.0], [60.0, 20.0, 5.0]);
    Mesh::combine(Combine::Join, &[foot, cap]).unwrap()
}

#[test]
fn a_part_in_another_one_overlaps_it_also_in_a_group() {
    let (_folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    set_number(&mut window, "Size X", "20");
    let start = number(&window, "Position Y");
    click(&mut window, "Copy");
    set_number(&mut window, "Position Y", &start.to_string());
    check(&mut window);
    let both = "cube-binary and cube-binary copy overlap.";
    window.get_by_label(both);
    shot(&mut window, "checks-inside");
    click(&mut window, both);
    window.get_by_label("2 objects picked");
    click(&mut window, "Group");
    check_again(&mut window);
    window.get_by_label(both);
}

#[test]
fn what_hangs_is_found_after_turning_and_next_to_a_loose_piece() {
    let over = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, -1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0, 25.0],
    ];
    let over = tee().placed(&Transform::new(over).unwrap()).unwrap();
    let (_folder, mut window) = with_shape("tee", &over);
    check(&mut window);
    window.get_by_label("Nothing found. That's no promise that it prints well.");
    press(&mut window, "tee");
    for _ in 0..2 {
        let turn = "Turn 90° around X";
        window.get_by_label(turn).scroll_to_me();
        window.run_steps(3);
        click(&mut window, turn);
    }
    window.get_by_label("Check again").scroll_to_me();
    window.run_steps(3);
    check_again(&mut window);
    let face = "A level face of tee, 500.0 mm², hangs 20.0 mm up.";
    shot(&mut window, "checks-hanging");
    assert_eq!(found(&window, "tee"), [face; 2]);
    drop(window);

    let frame = [
        block([-10.0, -10.0, 18.0], [80.0, 40.0, 10.0]),
        block([-5.0, -5.0, 17.0], [70.0, 30.0, 12.0]),
    ];
    let frame = Mesh::combine(Combine::Subtract, &frame).unwrap();
    let both = [tee().to_stl(), frame.to_stl()];
    let triangles = both.iter().map(|stl| (stl.len() as u32 - 84) / 50);
    let count: u32 = triangles.sum();
    let mut joined = both[0][..80].to_vec();
    joined.extend(count.to_le_bytes());
    joined.extend(both.iter().flat_map(|stl| &stl[84..]));
    let joined = Mesh::from_stl(&joined, Unit::Millimetre).unwrap();
    let (_folder, mut window) = with_shape("framed", &joined);
    check(&mut window);
    let face = "A level face of framed, 500.0 mm², hangs 20.0 mm up.";
    let loose = "1 of 2 pieces of framed start above the bed.";
    assert_eq!(found(&window, "framed"), [loose, face, face]);
}

#[test]
fn a_part_that_stands_on_another_one_is_fine() {
    let (_folder, mut window) = with_shape("base", &block([0.0; 3], [40.0, 40.0, 5.0]));
    press(&mut window, "base");
    let [x, y] = ["Position X", "Position Y"].map(|name| number(&window, name));
    click(&mut window, "Copy");
    // A smaller one, on top of the first.
    set_number(&mut window, "Size X", "10");
    for (name, value) in [("X", x + 10.0), ("Y", y + 10.0), ("Z", 5.0)] {
        set_number(&mut window, &format!("Position {name}"), &value.to_string());
    }
    check(&mut window);
    let touch = "base and base copy touch.";
    assert_eq!(found(&window, "base"), [touch]);
    click(&mut window, touch);
    click(&mut window, "Group");
    check_again(&mut window);
    window.get_by_label("Nothing found. That's no promise that it prints well.");
    // A millimetre higher it's in the air. The bed is no place for it.
    click(&mut window, "Ungroup");
    pick(&mut window, "base copy");
    set_number(&mut window, "Position Z", "6");
    check_again(&mut window);
    window.get_by_label("base copy starts 6.00 mm above the bed.");
    window.get_by_label("There's a gap of 1.00 mm under it. Move it down onto what's there.");
    // Beside the other one, there's only the bed.
    set_number(&mut window, "Position X", &(x + 60.0).to_string());
    check_again(&mut window);
    window.get_by_label("Nothing is under it. Drop to bed puts it down.");
}

#[test]
fn a_whole_group_in_the_air_can_be_put_down() {
    let (_folder, mut window) = with_shape("block", &block([0.0; 3], [10.0; 3]));
    press(&mut window, "block");
    click(&mut window, "Copy");
    for name in ["block", "block copy"] {
        pick(&mut window, name);
        set_number(&mut window, "Position Z", "10");
    }
    check(&mut window);
    let advice = "Nothing is under it. Drop to bed puts it down.";
    assert_eq!(window.query_all_by_label(advice).count(), 2);
    window.key_combination_modifiers(eframe::egui::Modifiers::COMMAND, &[eframe::egui::Key::A]);
    window.run_steps(3);
    click(&mut window, "Group");
    check_again(&mut window);
    assert_eq!(window.query_all_by_label(advice).count(), 2);
}

#[test]
fn a_part_without_an_inside_says_why() {
    let unknown = "so its walls, overlaps and what hangs can't be checked.";
    for (model, name, why) in [
        ("cube-open.stl", "cube-open", "isn't closed"),
        (
            "cube-inside-out.stl",
            "cube-inside-out",
            "has faces that look the wrong way",
        ),
        (
            "cube-one-face-reversed.stl",
            "cube-one-face-reversed",
            "has faces that look the wrong way",
        ),
    ] {
        let (_folder, mut window, _) = with_model(model);
        check(&mut window);
        assert_eq!(
            found(&window, "so its walls"),
            [format!("{name} {why}, {unknown}")]
        );
    }
}

#[test]
fn a_shape_that_only_leans_gets_no_remarks() {
    // Two arms that lean apart from one foot.
    let arm = |top: f64| {
        let ring = |x: f64, z: f64| {
            [
                [x, 0.0, z],
                [x + 5.0, 0.0, z],
                [x + 5.0, 5.0, z],
                [x, 5.0, z],
            ]
        };
        let corners = [ring(0.0, 1.0), ring(top, 120.0)].concat();
        let mut triangles = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
        for side in 0..4 {
            let next = (side + 1) % 4;
            triangles.extend([[side, next, next + 4], [side, next + 4, side + 4]]);
        }
        Mesh::new(&corners, &triangles).unwrap()
    };
    let foot = block([0.0; 3], [5.0, 5.0, 2.0]);
    let vee = Mesh::combine(Combine::Join, &[foot, arm(-44.0), arm(44.0)]).unwrap();
    let (_folder, mut window) = with_shape("vee", &vee);
    check(&mut window);
    window.get_by_label("Nothing found. That's no promise that it prints well.");
    drop(window);

    // A rod that hangs down from an arm does start in the air. Its ends are points.
    let rod = [
        [33.0, 2.5, 56.0],
        [30.0, 4.5, 56.0],
        [27.0, 2.5, 56.0],
        [30.0, 0.5, 56.0],
        [30.0, 2.5, 35.0],
        [30.0, 2.5, 77.0],
    ];
    let sides = (0..4).flat_map(|side| {
        let next = (side + 1) % 4;
        [[side, next, 5], [next, side, 4]]
    });
    let rod = Mesh::new(&rod, &sides.collect::<Vec<_>>()).unwrap();
    let post = block([0.0; 3], [5.0, 5.0, 80.0]);
    let beam = block([0.0, 0.0, 74.0], [40.0, 5.0, 6.0]);
    let gallows = Mesh::combine(Combine::Join, &[post, beam, rod]).unwrap();
    let (_folder, mut window) = with_shape("gallows", &gallows);
    check(&mut window);
    let starts = "Part of gallows starts 35.0 mm up, joined to nothing below it.";
    let finds = found(&window, "gallows");
    assert!(finds.contains(&starts.to_owned()), "{finds:?}");
    click(&mut window, starts);
    shot(&mut window, "checks-starts");
}

#[test]
fn a_part_that_is_too_tall_isnt_told_to_move() {
    let (_folder, mut window) = with_shape("mast", &block([0.0; 3], [10.0, 10.0, 300.0]));
    check(&mut window);
    window.get_by_label("mast: it's higher than the printer can print.");
    window.get_by_label("Lay it down, make it smaller, or cut it in pieces.");
}
