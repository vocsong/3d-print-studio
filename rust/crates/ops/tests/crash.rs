//! Ends the program in the middle of a backup, a restore or a deletion, at every point where it could
//! stop, and looks at what's there afterwards.

mod common;

use common::*;
use std::{
    env, fs,
    path::Path,
    process::{self, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};
use studio_core::{Error, ProjectId, Store};
use studio_ops::{
    delete_projects, look_at_backup, open_project, restore_backup, save_project, write_backup,
};

const WHAT: &str = "STUDIO_CRASH_TEST_WHAT";
const FOLDER: &str = "STUDIO_CRASH_TEST_FOLDER";
const AFTER: &str = "STUDIO_CRASH_TEST_AFTER";
/// What it ends with if it got to the end.
const DONE: i32 = 7;

/// The program that ends too soon. Does nothing in a normal test run.
#[test]
fn child_process() {
    let (Ok(what), Ok(folder), Ok(after)) = (env::var(WHAT), env::var(FOLDER), env::var(AFTER))
    else {
        return;
    };
    let (folder, after) = (Path::new(&folder), after.parse::<u32>().unwrap());
    let store = Store::open(&folder.join("library")).unwrap();
    let count = AtomicU32::new(0);
    let step = || {
        if count.fetch_add(1, Ordering::Relaxed) == after {
            // Nothing gets to tidy up, as when the computer goes off.
            process::abort();
        }
    };
    // It's asked before each step whether somebody still wants it, and says after it how far it is.
    let check = || {
        step();
        Ok::<_, Error>(())
    };
    let progress = |_: u64, _: u64| step();
    match &what[..] {
        "write" => drop(write_backup(&store, &folder.join("new"), &progress, &check).unwrap()),
        "restore" => {
            drop(restore_backup(&store, &folder.join("good"), &progress, &check).unwrap());
        }
        "save" => save_project(&store, ProjectId(1), &folder.join("new"), &check).unwrap(),
        "delete" => drop(delete_projects(&store, &[ProjectId(1)], &check).unwrap()),
        _ => drop(open_project(&store, &folder.join("good"), &check).unwrap()),
    }
    drop(store);
    process::exit(DONE);
}

/// Runs it again and again, each time a step further, until it gets to the end. Returns how often
/// that was.
fn at_every_step(what: &str, folder: &Path, look: impl Fn(bool, u32)) -> u32 {
    for after in 0..500 {
        let ended = Command::new(env::current_exe().unwrap())
            .args(["--exact", "child_process"])
            .env(WHAT, what)
            .env(FOLDER, folder)
            .env(AFTER, after.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let done = ended.code() == Some(DONE);
        look(done, after);
        if done {
            return after;
        }
    }
    panic!("{what} never ends");
}

fn titles(folder: &Path) -> Vec<String> {
    let store = Store::open(&folder.join("library")).unwrap();
    // Everything in it can still be read.
    for (sha256, size) in store.files().unwrap() {
        store.open_file(&sha256, size).unwrap();
    }
    let projects = store.projects().unwrap();
    projects.into_iter().map(|project| project.title).collect()
}

#[test]
fn a_backup_is_there_completely_or_not_at_all() {
    let folder = tempfile::tempdir().unwrap();
    drop(library(&folder.path().join("library"), "Lamp"));
    let new = folder.path().join("new");
    fs::write(&new, "what was there before").unwrap();
    let steps = at_every_step("write", folder.path(), |done, step| {
        assert_eq!(titles(folder.path()), ["Lamp"], "{step}");
        if done {
            assert_eq!(look_at_backup(&new).unwrap().projects, 1);
        } else {
            assert_eq!(fs::read(&new).unwrap(), b"what was there before", "{step}");
        }
        let work = folder.path().join("library").join("work");
        assert_eq!(fs::read_dir(work).unwrap().count(), 0, "{step}");
    });
    assert!(steps > 5, "{steps}");
}

#[test]
fn a_restore_replaces_everything_or_nothing() {
    let (folder, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (store, _) = library(other.path(), "Lamp");
    let good = folder.path().join("good");
    write_backup(&store, &good, &|_, _| {}, &|| Ok(())).unwrap();
    drop(library(&folder.path().join("library"), "Other"));
    let steps = at_every_step("restore", folder.path(), |done, step| {
        let expected = if done { "Lamp" } else { "Other" };
        assert_eq!(titles(folder.path()), [expected], "{step}");
        let store = Store::open(&folder.path().join("library")).unwrap();
        let old = store.old_libraries().unwrap();
        assert_eq!(old.len(), usize::from(done), "{step}");
        assert!(!store.root().join("new-library").exists(), "{step}");
    });
    assert!(steps > 5, "{steps}");
}

#[test]
fn a_project_moves_completely_or_not_at_all() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("library");
    let blank = serde_json::to_value(studio_scene::Scene::<i64>::blank()).unwrap();
    let create = serde_json::json!({"operation": "create"});
    let make = |store: &Store| store.save(|c| c.create_project("Lamp", &blank, &create));
    make(&Store::open(&path).unwrap()).unwrap();
    let steps = at_every_step("save", folder.path(), |done, step| {
        assert_eq!(folder.path().join("new").exists(), done, "{step}");
    });
    assert!(steps > 2, "{steps}");
    fs::rename(folder.path().join("new"), folder.path().join("good")).unwrap();
    let steps = at_every_step("open", folder.path(), |done, step| {
        assert_eq!(titles(folder.path()).len(), 1 + usize::from(done), "{step}");
    });
    assert!(steps > 2, "{steps}");

    let bin = |store: &Store| store.save(|c| c.put_in_bin(ProjectId(1)));
    bin(&Store::open(&path).unwrap()).unwrap();
    let steps = at_every_step("delete", folder.path(), |done, step| {
        assert_eq!(titles(folder.path()).len(), 2 - usize::from(done), "{step}");
    });
    assert!(steps > 0, "{steps}");
}
