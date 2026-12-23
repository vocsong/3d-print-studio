//! Looking a plate over before printing, the way a person would.

mod common;

use common::*;
use egui_kittest::kittest::Queryable as _;

fn check(window: &mut Window) {
    click(window, "Check");
    wait_until(window, |window| {
        window.query_by_label("Looking it over…").is_none()
    });
}

#[test]
fn what_is_found_is_listed_and_shown() {
    let (_folder, mut window, _) = with_model("overlapping-parts.3mf");
    check(&mut window);
    window.get_by_label("Object 1 and Object 2 overlap.");
    // They start at -7 and -1.5 mm.
    window.get_by_label("Object 1: it isn't completely over the bed.");
    window.get_by_label("4 things to look at.");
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
    click(&mut window, "Check again");
    wait_until(&mut window, |window| {
        window.query_by_label("Looking it over…").is_none()
    });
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
            &["thin-rib has a wall or rib under 0.42 mm between 1.0 and 7.0 mm up."][..],
            "checks-rib",
        ),
        (
            "pieces-one-raised.stl",
            &["1 of 2 pieces of pieces-one-raised start above the bed."],
            "checks-raised",
        ),
        (
            "pieces-crossing.stl",
            &["The surface of pieces-crossing goes through itself in 10 places."],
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
