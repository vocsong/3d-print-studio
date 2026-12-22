use std::{
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// The other window tests don't start the program, so they can't tell if it fails to open.
#[test]
fn the_real_window_opens_and_draws() {
    let mut app = Command::new(env!("CARGO_BIN_EXE_vocs-3d-studio"))
        .arg("--check-window")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the app should start");
    let deadline = Instant::now() + Duration::from_secs(60);
    while app.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            app.kill().unwrap();
            panic!("the window didn't draw within 60 seconds");
        }
        sleep(Duration::from_millis(50));
    }
    let output = app.wait_with_output().unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(shown.trim(), "window drew");
}
