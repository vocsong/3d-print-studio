//! Closing the window while Studio is still working.

mod common;

use common::*;
use eframe::egui::ViewportCommand as Command;
use egui_kittest::kittest::Queryable as _;
use std::sync::{Arc, Mutex, atomic::Ordering};
use studio_app::Engine;
use studio_core::{Error, Store};
use studio_slicer::{SLICE, SliceRequest, made_up_slice, queue_slice, save_slice};

/// A window, and the library that it has open. Something in there can be going on for as long as the
/// test wants.
fn start(folder: &std::path::Path) -> (Window, Picked, Arc<Store>) {
    let kept: Arc<Mutex<Option<Arc<Store>>>> = Arc::default();
    let keep = kept.clone();
    let (mut window, picked) = open_with(folder, move |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        let engine = Engine::start(store, worker, Some(nowhere), wake)?.at_rest();
        *keep.lock().unwrap() = Some(engine.store.clone());
        Ok(engine)
    });
    window.run_steps(3);
    let store = kept.lock().unwrap().take().unwrap();
    (window, picked, store)
}

/// A slice that waits until the test does it.
fn queue(store: &Store) {
    let request = SliceRequest {
        project: 1,
        revision: 1,
        plate: "1".to_owned(),
        profile: "made-up-pla".to_owned(),
        hash: String::new(),
        accepted: false,
        name: "Plate 1 of Lamp".to_owned(),
    };
    queue_slice(store, &request).unwrap();
}

#[test]
fn the_window_closes_once_everything_is_done() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _, store) = start(folder.path());
    assert_eq!(close(&mut window, false), [], "nothing is going on");
    let asks = window.state().asks();
    assert!(!asks.load(Ordering::Acquire));
    queue(&store);
    assert_eq!(close(&mut window, false), [Command::CancelClose]);
    assert!(says(&window, "Studio isn't done yet"));
    assert!(says(&window, "Slicing Plate 1 of Lamp"));
    shot(&mut window, "closing");
    click(&mut window, "Keep it open");
    assert!(!says(&window, "Studio isn't done yet"));

    // Minimized, nobody would see the question.
    let shown = [
        Command::CancelClose,
        Command::Minimized(false),
        Command::Focus,
    ];
    assert_eq!(close(&mut window, true), shown);
    window.get_by_label("Close when it's done").click();
    let commands: Vec<_> = (0..3).flat_map(|_| step(&mut window)).collect();
    assert_eq!(commands, [Command::Minimized(true)]);
    assert!(says(&window, "Studio closes when it's done."));
    // Somebody looks at it again, and changes their mind.
    click(&mut window, "Keep it open");
    close(&mut window, false);
    click(&mut window, "Close when it's done");
    assert_eq!(step(&mut window), []);
    store
        .run_next_job(SLICE, |_| made_up_slice(&store), save_slice)
        .unwrap();
    assert_eq!(step(&mut window), [Command::Close]);
    assert_eq!(close(&mut window, true), []);
}

/// Nobody would hear about it if the window closed anyway.
#[test]
fn it_stays_open_if_something_goes_wrong() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _, store) = start(folder.path());
    let fail = || {
        let work = |_: &studio_core::RunningJob<'_>| Err(Error::Job("It didn't fit.".to_owned()));
        store.run_next_job(SLICE, work, save_slice).unwrap();
    };
    // What went wrong before doesn't count.
    queue(&store);
    fail();
    queue(&store);
    close(&mut window, false);
    click(&mut window, "Close when it's done");
    assert_eq!(step(&mut window), []);
    fail();
    let shown = [Command::Minimized(false), Command::Focus];
    assert_eq!(step(&mut window), shown);
    assert_eq!(step(&mut window), []);
    assert!(!says(&window, "Studio closes when it's done."));
}

#[test]
fn it_can_close_right_away() {
    let folder = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let (mut window, picked, store) = start(folder.path());
    queue(&store);
    // Files that are being written count too.
    click(&mut window, "Settings");
    *picked.lock().unwrap() = Some(place.path().to_owned());
    window.get_by_label("Make a backup…").click();
    window.run_steps(1);
    close(&mut window, false);
    assert!(says(&window, "Slicing Plate 1 of Lamp"));
    window.get_by_label("Close now").click();
    let commands: Vec<_> = (0..3).flat_map(|_| step(&mut window)).collect();
    assert_eq!(commands, [Command::Close]);
    assert_eq!(close(&mut window, false), []);
}
