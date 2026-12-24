//! A report helps without telling anything about the user.

mod common;

use common::*;
use std::{panic, sync::Arc, thread};
use studio_core::{MemorySecrets, Store};
use studio_ops::{Log, Seen, closed, report, watch};
use studio_providers::Connections;

/// The only test here, because it changes what happens when anything in this program crashes.
#[test]
fn a_report_says_nothing_about_the_user() {
    let folder = tempfile::tempdir().unwrap();
    let log = Log::new(folder.path());
    let seen = Seen {
        graphics: "Made up, Vulkan".to_owned(),
        slicer: Some("2.9.1".to_owned()),
    };
    let tell = |store: &Arc<Store>, secrets: &Arc<MemorySecrets>| {
        let connections = Connections::new(store.clone(), secrets.clone());
        report(store, &connections, &log, &seen).unwrap()
    };
    let (store, secrets) = library(folder.path(), "Grandma's lamp");
    log.opened();
    watch();
    // What a crash says can have anything in it, unless it's fixed in the program.
    let secret = format!("the key is {KEY}, and the lamp's in {:?}", folder.path());
    let crash = thread::spawn(move || panic!("{secret}"));
    assert!(crash.join().is_err());
    let crash = thread::spawn(|| panic!("nobody thought of that"));
    assert!(crash.join().is_err());
    let _ = panic::take_hook();
    closed();
    let staged = store.stage(&mut &b"left behind"[..], "secret.stl", "mesh");
    drop(staged.unwrap());

    let text = tell(&store, &secrets);
    println!("{text}");
    for part in [
        "Graphics   Made up, Vulkan\n",
        "Library    1 project with 1 version, 2 files of 0.7 MB\n",
        "Unused     1 file of 0.0 MB\n",
        "Jobs       import: 1 queued\n",
        "Slicer     Bambu Studio 2.9.1\n",
        "Printers   1 P2S\n",
        "Prints     1 waiting\n",
        "Services   Brave Search on, MyMiniFactory off, The language model off, Meshy on\n",
        "Made       1 making, 1 ready, 1 sending, 1 unclear, 1 waiting\n",
        " opened\n",
        " crashed at crates/ops/tests/report.rs:",
        ": nobody thought of that\n",
        " closed\n",
    ] {
        assert!(text.contains(part), "{part:?} isn't in it");
    }
    assert_eq!(text.matches("crashed at").count(), 2);
    // Whose it is, what's in it, where it is, and how to get in.
    let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER"));
    let place = folder.path().file_name().unwrap().to_str().unwrap();
    for part in [
        KEY,
        CODE,
        "Grandma",
        "lamp",
        "Workshop",
        "192.168",
        "01P00A12",
        "owl",
        ".stl",
        "printer-1",
        "task-1",
        place,
        &user.unwrap_or_else(|_| "nobody at all".to_owned()),
    ] {
        assert!(!text.contains(part), "{part} is in it");
    }

    // A library with nothing in it can be told about too.
    let other = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(other.path()).unwrap());
    let text = tell(&store, &secrets);
    assert!(text.contains("Library    0 projects with 0 versions, 0 files of 0.0 MB\n"));
    assert!(text.contains("Jobs       none\n") && text.contains("Printers   none\n"));
}
