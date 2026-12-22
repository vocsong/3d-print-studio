use egui_kittest::{Harness, kittest::Queryable as _};
use studio_app::{StudioApp, TITLE};

#[test]
fn window_says_what_is_not_available() {
    let mut window = Harness::new_eframe(|_| StudioApp);
    window.run();
    window.get_by_label(TITLE);
    window.get_by_label("Early build. Importing, editing and slicing aren't available here yet.");
}

/// Later slices draw the 3D view with this renderer, so prove it works on every CI platform.
#[test]
fn window_draws_visible_text() {
    let mut window = Harness::builder()
        .with_size([640.0, 360.0])
        .wgpu()
        .build_eframe(|_| StudioApp);
    window.run();
    let image = window.render().expect("the window should render");
    let background = *image.get_pixel(image.width() - 5, image.height() - 5);
    let drawn = image.pixels().filter(|pixel| **pixel != background).count();
    assert!(
        drawn > 500,
        "only {drawn} pixels differ from the background"
    );
}
