//! Two versions of a project next to each other.

mod common;

use common::*;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::kittest::Queryable as _;

/// What both views show.
fn views(window: &mut Window) -> [Vec<[u8; 4]>; 2] {
    let image = window.render().unwrap();
    let mut places: Vec<_> = window
        .get_all_by_label("3D view")
        .map(|view| view.rect())
        .collect();
    places.sort_by(|a, b| a.left().total_cmp(&b.left()));
    let [left, right] = &places[..] else {
        panic!("{places:?}")
    };
    [left, right].map(|place| {
        let place = place.shrink(4.0);
        let mut found = Vec::new();
        for y in place.top() as u32..place.bottom() as u32 {
            for x in place.left() as u32..place.right() as u32 {
                found.push(image.get_pixel(x, y).0);
            }
        }
        found
    })
}

#[test]
fn two_versions_are_shown_next_to_each_other() {
    let (_folder, mut window, _) = with_model("cube-binary.stl");
    press(&mut window, "cube-binary");
    set_number(&mut window, "Size Z", "3");
    click(&mut window, "Copy");
    type_into(&mut window, "Name", "Second");
    window.key_press(egui::Key::Enter);
    wait_until(&mut window, |window| says(window, "Version 4"));
    click(&mut window, "Versions");
    shot(&mut window, "versions");
    click(&mut window, "Compare version 1");
    wait_until(&mut window, |window| {
        window.query_all_by_label("3D view").count() == 2
    });
    window.run_steps(5);
    window.get_by_label("Version 1");
    window.get_by_label("the one you have now");
    window.get_by_label("What's different, in 2 parts");
    window.get_by_label("It's new.");
    assert!(says(&window, "It's turned, resized or mirrored."));
    assert!(says(&window, "instead of 1 × 1 × 1 mm."));
    let before = views(&mut window);
    assert_ne!(before[0], before[1]);
    shot(&mut window, "compare");

    // Turning one turns the other.
    let left = window.get_all_by_label("3D view").next().unwrap().rect();
    window.event(egui::Event::PointerMoved(left.center()));
    hold(&mut window, left.center(), true);
    window.event(egui::Event::PointerMoved(
        left.center() + egui::vec2(90.0, 40.0),
    ));
    window.run_steps(2);
    hold(&mut window, left.center() + egui::vec2(90.0, 40.0), false);
    window.run_steps(3);
    let after = views(&mut window);
    assert!(before[0] != after[0] && before[1] != after[1]);

    click(&mut window, "Show Second");
    window.run_steps(3);
    assert_ne!(views(&mut window)[1], after[1]);
    // And back to where it was.
    click(&mut window, "Back");
    window.get_by_label("Back to library");
    window.get_by_role_and_label(Role::TextInput, "Name");

    // Going back to that version makes one that's the same.
    click(&mut window, "Versions");
    click(&mut window, "Go back to version 1");
    wait_until(&mut window, |window| says(window, "Version 5"));
    click(&mut window, "Versions");
    click(&mut window, "Compare version 1");
    wait_until(&mut window, |window| {
        says(window, "Every part is the same.")
    });
}
