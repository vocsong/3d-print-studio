//! Backups: what's in them, what isn't, and what happens after one is restored.

mod common;

use common::*;
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    fs::{self, File},
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
};
use studio_core::{
    AssetId, Error, JobState, MemorySecrets, ProjectId, Record, Secrets as _, Store,
};
use studio_ops::{BackupFacts, go_back, look_at_backup, restore_backup, write_backup};
use studio_printer::records::{PRINT, PRINTER, PrintRecord, PrinterRecord};
use studio_providers::{Connections, Service, made::Made};

fn fine() -> Result<(), Error> {
    Ok(())
}

fn nothing(_: u64, _: u64) {}

fn write(store: &Store, to: &Path) -> Result<BackupFacts, Error> {
    write_backup(store, to, &nothing, &fine)
}

fn restore(store: &Store, from: &Path) -> Result<BackupFacts, Error> {
    restore_backup(store, from, &nothing, &fine)
}

fn title(store: &Store) -> String {
    store.project(ProjectId(1)).unwrap().title
}

#[test]
fn a_backup_brings_everything_back() {
    let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("Vocs 3D Studio 2026-12-24.studio-backup");
    let (store, _) = library(mine.path(), "Lamp");
    let steps = RefCell::new(Vec::new());
    let seen = Mutex::new(Vec::new());
    let progress = |done: u64, all: u64| seen.lock().unwrap().push((done, all));
    let facts = write_backup(&store, &path, &progress, &fine).unwrap();
    steps.borrow_mut().extend(seen.lock().unwrap().drain(..));
    let steps = steps.into_inner();
    assert!(steps.windows(2).all(|two| two[0].0 <= two[1].0));
    assert_eq!(steps.last(), Some(&(facts.bytes, facts.bytes)));
    assert_eq!(
        (facts.projects, look_at_backup(&path).unwrap()),
        (1, facts.clone())
    );
    // Nothing is left of the copy, here or there.
    assert_eq!(fs::read_dir(place.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(mine.path().join("work")).unwrap().count(), 0);
    assert!(fs::metadata(&path).unwrap().len() < facts.bytes / 2);

    // On another computer, where there's another library.
    let (there, _) = library(other.path(), "Other");
    assert_eq!(restore(&there, &path).unwrap(), facts);
    assert_eq!(title(&there), "Other");
    drop(there);
    let there = Store::open(other.path()).unwrap();
    assert_eq!(title(&there), "Lamp");
    assert_eq!(there.read_asset(AssetId(1)).unwrap(), b"Lamp");
    assert_eq!(there.read_asset(AssetId(3)).unwrap(), b"Lamp");
    assert_eq!(there.read_asset(AssetId(2)).unwrap().len(), 700_000);
    let revision = there.revision(ProjectId(1), 1).unwrap();
    assert_eq!(revision.scene, json!({"title": "Lamp"}));

    // The one that was there is only a step away.
    let old = there.old_libraries().unwrap().remove(0);
    go_back(&there, &old.name).unwrap();
    drop(there);
    assert_eq!(title(&Store::open(other.path()).unwrap()), "Other");
}

#[test]
fn nothing_goes_on_by_itself_after_that() {
    let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("a.studio-backup");
    let (store, _) = library(mine.path(), "Lamp");
    write(&store, &path).unwrap();
    let there = Store::open(other.path()).unwrap();
    restore(&there, &path).unwrap();
    drop(there);
    let there = Arc::new(Store::open(other.path()).unwrap());

    let jobs = there.recent_jobs(10).unwrap();
    assert!(jobs.iter().all(|job| job.state == JobState::Cancelled));
    let printers: Vec<Record<PrinterRecord>> = there.records(PRINTER, None).unwrap();
    assert!(printers[0].body.held);
    let prints: Vec<Record<PrintRecord>> = there.records(PRINT, Some(printers[0].id)).unwrap();
    assert_eq!(prints[0].body, print());

    let made: Vec<Record<Value>> = there.records("made", None).unwrap();
    let states: Vec<_> = made.iter().map(|one| one.body["state"].clone()).collect();
    assert_eq!(states, ["failed", "unclear", "failed", "ready", "unclear"]);
    // What was never sent can't have cost anything. The rest still counts.
    let counts: Vec<_> = made
        .iter()
        .map(|one| one.body["reserved"].clone())
        .collect();
    assert_eq!(counts, [0, 20, 20, 20, 20]);
    let _: Vec<Record<Made>> = there.records("made", None).unwrap();
    let connections = Connections::new(there.clone(), Arc::new(MemorySecrets::default()));
    let meshy = connections.meshy().unwrap();
    assert!(!meshy.on && !meshy.has_key);
    // The others cost nothing, so they stay as they were.
    assert!(connections.get(Service::Brave).unwrap().on);

    // The library that the backup is from wasn't changed.
    let printers: Vec<Record<PrinterRecord>> = store.records(PRINTER, None).unwrap();
    assert!(!printers[0].body.held);
}

/// Keys and codes are only in the system's password store.
#[test]
fn no_key_is_in_a_backup() {
    let mine = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("a.studio-backup");
    let (store, secrets) = library(mine.path(), "Lamp");
    write(&store, &path).unwrap();
    let mut bytes = Vec::new();
    let mut backup = GzDecoder::new(File::open(&path).unwrap());
    backup.read_to_end(&mut bytes).unwrap();
    let has = |text: &str| {
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    };
    assert!(has("Workshop") && has("printer-1"));
    assert!(!has(KEY) && !has(CODE));
    assert!(secrets.get("printer-1").unwrap().is_some());
}

#[test]
fn a_bad_backup_changes_nothing() {
    let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("a.studio-backup");
    let (store, _) = library(mine.path(), "Lamp");
    write(&store, &path).unwrap();
    let good = fs::read(&path).unwrap();
    let (there, _) = library(other.path(), "Other");
    let bad = place.path().join("bad.studio-backup");
    let mut changed = good.clone();
    let middle = changed.len() / 2;
    // One bit can make no difference, because the same thing can be compressed in several ways.
    changed[middle..middle + 64].fill(0xAA);
    for bytes in [
        &b""[..],
        b"something else",
        &good[..good.len() - 9],
        &changed,
    ] {
        fs::write(&bad, bytes).unwrap();
        assert!(restore(&there, &bad).is_err());
        assert!(!there.is_new_library_ready());
        assert!(!other.path().join("new-library").exists());
    }
    // Nobody wants it any more.
    let stop = || Err(Error::Cancelled);
    let stopped = restore_backup(&there, &path, &nothing, &stop);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    let stopped = write_backup(&there, &path, &nothing, &stop);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert_eq!(fs::read(&path).unwrap(), good);
    drop(there);
    let there = Store::open(other.path()).unwrap();
    assert_eq!(title(&there), "Other");
    assert!(there.old_libraries().unwrap().is_empty());
}

#[test]
fn a_damaged_library_makes_no_backup() {
    let mine = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("a.studio-backup");
    let (store, _) = library(mine.path(), "Lamp");
    let inside = mine.path().join("assets").join("a.studio-backup");
    assert!(write(&store, &inside).is_err() && !inside.exists());
    let nowhere = place.path().join("nowhere").join("a.studio-backup");
    assert!(write(&store, &nowhere).is_err());
    for (sha256, size) in store.files().unwrap() {
        let file = mine
            .path()
            .join("assets")
            .join(&sha256[..2])
            .join(&sha256[2..]);
        let bytes = fs::read(&file).unwrap();
        let mut other = bytes.clone();
        other[0] ^= 1;
        fs::write(&file, other).unwrap();
        assert!(
            matches!(write(&store, &path), Err(Error::Damaged)),
            "{size}"
        );
        fs::remove_file(&file).unwrap();
        assert!(
            matches!(write(&store, &path), Err(Error::Damaged)),
            "{size}"
        );
        fs::write(&file, bytes).unwrap();
    }
    assert_eq!(fs::read_dir(place.path()).unwrap().count(), 0);
    write(&store, &path).unwrap();
}

/// Backups that `make_a_backup_to_keep` made, one on each system. They never change, so they also
/// show that a newer Studio can still restore them.
const KEPT: [(&str, &[u8]); 2] = [
    ("Windows", include_bytes!("kept/windows.studio-backup")),
    ("a Mac", include_bytes!("kept/mac.studio-backup")),
];

#[test]
fn a_backup_from_the_other_system_is_restored() {
    for (system, bytes) in KEPT {
        let (folder, place) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let path = place.path().join("a.studio-backup");
        fs::write(&path, bytes).unwrap();
        let store = Store::open(folder.path()).unwrap();
        assert_eq!(restore(&store, &path).unwrap().projects, 1, "{system}");
        drop(store);
        let store = Store::open(folder.path()).unwrap();
        assert_eq!(title(&store), "Lamp", "{system}");
        assert_eq!(store.read_asset(AssetId(1)).unwrap(), b"Lamp");
        assert_eq!(store.read_asset(AssetId(2)).unwrap().len(), 700_000);
        let revision = store.revision(ProjectId(1), 1).unwrap();
        assert_eq!(revision.scene, json!({"title": "Lamp"}));
        // The print that was waiting is still there, and so is its printer. It's on hold.
        let printers: Vec<Record<PrinterRecord>> = store.records(PRINTER, None).unwrap();
        assert!(printers[0].body.held, "{system}");
        let prints: Vec<Record<PrintRecord>> = store.records(PRINT, Some(printers[0].id)).unwrap();
        assert_eq!(prints[0].body, print(), "{system}");
        let jobs = store.recent_jobs(10).unwrap();
        assert!(jobs.iter().all(|job| job.state == JobState::Cancelled));
    }
}

/// Makes one of those. Everything in it is made up.
#[test]
#[ignore = "only makes a backup to keep. STUDIO_KEEP_BACKUP says where"]
fn make_a_backup_to_keep() {
    let to = std::env::var_os("STUDIO_KEEP_BACKUP").expect("STUDIO_KEEP_BACKUP says where");
    let folder = tempfile::tempdir().unwrap();
    let (store, _) = library(folder.path(), "Lamp");
    write(&store, Path::new(&to)).unwrap();
}
