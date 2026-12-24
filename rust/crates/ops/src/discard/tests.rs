//! Deleting for good, and what has to stay.

use super::*;
use crate::{
    open_project,
    project::tests::{fine, lamp, library, told},
    save_project,
};
use serde_json::json;
use studio_core::{JobId, RecordId};
use studio_printer::{
    link::Doing,
    records::{Kind, PRINT, PRINTER, PrintRecord, PrinterRecord, Seen, Stage},
};
use studio_slicer::{SliceRequest, made_up_slice, queue_slice, save_slice};
use tempfile::tempdir;

/// Two projects with the same content. Each has files of its own.
fn two(store: &Store) -> [ProjectId; 2] {
    let first = lamp(store);
    let place = tempdir().unwrap();
    let path = place.path().join("lamp");
    save_project(store, first, &path, &fine).unwrap();
    [first, open_project(store, &path, &fine).unwrap()]
}

/// The import that made this project, of this file.
fn import(store: &Store, project: ProjectId, file: i64) -> JobId {
    let payload = json!({ "file": file, "unit": "Millimetre", "into": null });
    store.save(|c| c.queue_job(IMPORT, &payload)).unwrap();
    let made = json!({ "project": project.0 });
    let job = store.run_next_job(IMPORT, |_| Ok(()), |_, ()| Ok(made));
    job.unwrap().unwrap().id
}

fn queue(store: &Store, project: ProjectId) -> JobId {
    let request = SliceRequest {
        project: project.0,
        revision: 3,
        plate: "1".to_owned(),
        profile: "made-up-pla".to_owned(),
        hash: String::new(),
        accepted: false,
        name: "Plate 1 of Lamp".to_owned(),
    };
    queue_slice(store, &request).unwrap()
}

fn slice(store: &Store, project: ProjectId) -> JobId {
    queue(store, project);
    let job = store.run_next_job(SLICE, |_| made_up_slice(store), save_slice);
    job.unwrap().unwrap().id
}

fn file_of(store: &Store, slice: JobId) -> AssetId {
    AssetId(slice_result(&store.job(slice).unwrap()).unwrap().file)
}

/// A printer that has this slice, in this stage.
fn print(store: &Store, slice: JobId, stage: Stage) -> (RecordId, RecordId) {
    let printer = PrinterRecord {
        name: "Workshop".to_owned(),
        kind: Kind::Simulator,
        serial: "SIM-1".to_owned(),
        connection: 1,
        facts: Default::default(),
        spools: Default::default(),
        held: false,
        removed: false,
    };
    let print = PrintRecord {
        name: "Plate 1 of Lamp".to_owned(),
        slice: slice.0,
        file: file_of(store, slice).0,
        sha256: "ab".repeat(32),
        size: 3,
        materials: vec!["PLA".to_owned()],
        nozzle: 0.4,
        plate: "Textured PEI Plate".to_owned(),
        trays: Vec::new(),
        spools: 0,
        stage,
        note: None,
        turn: 0,
        job: None,
        until: None,
        receipt: None,
        ordered: None,
        seen: None,
        result: None,
        again: None,
    };
    let add = |changes: &Changes<'_>| {
        let printer = changes.add_record(PRINTER, None, &printer)?;
        Ok((printer, changes.add_record(PRINT, Some(printer), &print)?))
    };
    store.save(add).unwrap()
}

fn put_in_bin(store: &Store, ids: &[ProjectId]) {
    let put = |changes: &Changes<'_>| ids.iter().try_for_each(|id| changes.put_in_bin(*id));
    store.save(put).unwrap();
}

/// Everything in the library, down to the content of its files.
fn whole(store: &Store) -> (Vec<String>, usize) {
    let files = store.files().unwrap();
    for (sha256, size) in &files {
        store.open_file(sha256, *size).unwrap();
    }
    let mut all: Vec<_> = Vec::new();
    for project in store.projects().unwrap() {
        all.push(told(store, project.id).to_string());
    }
    for job in store.recent_jobs(100).unwrap() {
        all.push(format!("{job:?}"));
    }
    (all, files.len())
}

#[test]
fn a_project_goes_with_everything_that_belongs_to_it() {
    let (_folder, store) = library();
    let [first, second] = two(&store);
    let before = told(&store, second);
    let imported = import(&store, first, 5);
    let slices = [first, second].map(|project| slice(&store, project));
    let sliced = file_of(&store, slices[0]);
    // It was printed, and that isn't undone.
    let (_, printed) = print(&store, slices[0], Stage::Seen);
    let files = store.files().unwrap().len();

    put_in_bin(&store, &[first]);
    let gone = delete_projects(&store, &[first], &fine).unwrap();
    // The other project has the same content in files of its own.
    assert_eq!(gone, Amount::default());
    assert_eq!(told(&store, second), before);
    assert_eq!(store.files().unwrap().len(), files);
    let missing = |id: AssetId| matches!(store.asset(id), Err(Error::NotFound(_)));
    assert!((1..=6).map(AssetId).all(missing) && missing(sliced));
    for job in [imported, slices[0]] {
        assert!(matches!(store.job(job), Err(Error::NotFound(_))));
    }
    store.read_asset(file_of(&store, slices[1])).unwrap();
    store.record::<PrintRecord>(PRINT, printed).unwrap();

    put_in_bin(&store, &[second]);
    let gone = delete_projects(&store, &[second], &fine).unwrap();
    assert_eq!(gone.files, files);
    assert!(gone.bytes > 1000);
    assert!(store.files().unwrap().is_empty() && store.projects().unwrap().is_empty());
    assert_eq!(store.unused().unwrap(), Amount::default());
}

#[test]
fn nothing_goes_while_something_still_needs_it() {
    let (_folder, store) = library();
    let [first, second] = two(&store);
    let sliced = slice(&store, second);
    let refused = |ids: &[ProjectId], why: &str| {
        let before = whole(&store);
        let error = delete_projects(&store, ids, &fine).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert_eq!(whole(&store), before);
    };
    refused(&[first], "Only a project in the bin");
    put_in_bin(&store, &[first]);
    // All of them, or none.
    refused(&[first, second], "Only a project in the bin");
    put_in_bin(&store, &[second]);

    let waiting = queue(&store, second);
    refused(&[first, second], "Lamp is still being imported or sliced.");
    store.cancel_job(waiting).unwrap();

    let (printer, print) = print(&store, sliced, Stage::Waiting);
    let set = |stage: Stage, seen: Option<Seen>| {
        let change = |changes: &Changes<'_>| {
            let mut body = changes.record::<PrintRecord>(PRINT, print)?.body;
            (body.stage, body.seen) = (stage, seen);
            changes.set_record(PRINT, print, &body)
        };
        store.save(change).unwrap();
    };
    for stage in [
        Stage::Waiting,
        Stage::Sending,
        Stage::Sent,
        Stage::Starting,
        Stage::Accepted,
        Stage::Unclear,
    ] {
        set(stage, None);
        refused(&[second], "A print of Lamp is waiting or going on.");
    }
    // What it takes is noted at its end, so the slice has to be there until then.
    let seen = |doing: Doing| Seen {
        doing,
        at: 5000.0,
        lost: false,
        percent: None,
    };
    for doing in [Doing::Preparing, Doing::Printing, Doing::Paused] {
        set(Stage::Seen, Some(seen(doing)));
        refused(&[second], "A print of Lamp is waiting or going on.");
    }
    set(Stage::Seen, Some(seen(Doing::Finished)));
    store
        .save(|changes| {
            let needed = still_needed(changes)?;
            assert!(needed.is_empty(), "{needed:?}");
            Ok(())
        })
        .unwrap();
    set(Stage::Waiting, None);
    // Nobody wants it.
    let stop = || Err(Error::Cancelled);
    let before = whole(&store);
    assert!(delete_projects(&store, &[first], &stop).is_err());
    assert_eq!(whole(&store), before);

    // A printer that was taken away prints nothing any more.
    let mut away = store.record::<PrinterRecord>(PRINTER, printer).unwrap();
    away.body.removed = true;
    let take = |changes: &Changes<'_>| changes.set_record(PRINTER, printer, &away.body);
    store.save(take).unwrap();
    delete_projects(&store, &[first, second], &fine).unwrap();
    assert!(store.projects().unwrap().is_empty());
}

/// That never happens by itself.
#[test]
fn a_file_that_another_project_names_too_stays() {
    let (_folder, store) = library();
    let id = lamp(&store);
    let scene = store.revision(id, 2).unwrap().scene;
    let copy = |changes: &Changes<'_>| changes.create_project("Copy", &scene, &json!({}));
    let copy = store.save(copy).unwrap();
    // One of its versions can't be read any more.
    let broken = |changes: &Changes<'_>| changes.revise(id, 6, &json!({"new": 1}), &json!({}));
    store.save(broken).unwrap();

    put_in_bin(&store, &[id]);
    let gone = delete_projects(&store, &[id], &fine).unwrap();
    // Only the second part wasn't in the copy.
    assert_eq!(gone.files, 1);
    told(&store, copy);
}

#[test]
fn old_work_goes_when_nobody_waits_for_it() {
    let (_folder, store) = library();
    let id = lamp(&store);
    let [sliced, waiting] = [0; 2].map(|_| slice(&store, id));
    print(&store, waiting, Stage::Waiting);
    // One import worked, and the file of the other one can't be read.
    let good = import(&store, id, 5);
    let staged = store.stage(&mut &[7; 5000][..], "broken.stl", "original");
    let broken = store.save(|c| c.add_asset(&staged.unwrap())).unwrap();
    let payload = json!({ "file": broken.0, "unit": "Millimetre", "into": null });
    let failed = store.save(|c| c.queue_job(IMPORT, &payload)).unwrap();
    let refuse = |_: &studio_core::RunningJob<'_>| Err::<(), _>(refuse("It's broken."));
    let refused = store.run_next_job(IMPORT, refuse, |_, ()| Ok(json!({})));
    assert_eq!(refused.unwrap().unwrap().state, JobState::Failed);
    let before = told(&store, id);

    let (never, always) = ("2000-01-01", "9999-01-01");
    assert_eq!(count_old_work(&store, never).unwrap(), Amount::default());
    assert_eq!(delete_old_work(&store, never).unwrap(), Amount::default());
    let found = count_old_work(&store, always).unwrap();
    // The one that waits has the same content as the other one.
    assert_eq!(found.files, 2);
    let gone = delete_old_work(&store, always).unwrap();
    assert_eq!((gone.files, gone.bytes), (1, 5000));
    for job in [sliced, failed] {
        assert!(matches!(store.job(job), Err(Error::NotFound(_))));
    }
    store.job(good).unwrap();
    store.read_asset(file_of(&store, waiting)).unwrap();
    assert_eq!(told(&store, id), before);
    assert_eq!(count_old_work(&store, always).unwrap(), Amount::default());
}

/// A backup has the library as it was when it began.
#[test]
fn a_project_can_be_deleted_while_a_backup_is_made() {
    let (folder, store) = library();
    let id = lamp(&store);
    let before = told(&store, id);
    put_in_bin(&store, &[id]);
    let place = tempdir().unwrap();
    let backup = place.path().join("backup");
    let asked = std::cell::Cell::new(0);
    let check = || {
        asked.set(asked.get() + 1);
        // Its files are being read by then.
        if asked.get() == 3 {
            delete_projects(&store, &[id], &fine)?;
        }
        Ok(())
    };
    crate::write_backup(&store, &backup, &|_, _| {}, &check).unwrap();
    assert!(asked.get() > 3 && store.projects().unwrap().is_empty());
    // They weren't in the way of the backup, and can go now.
    assert!(store.delete_unused().unwrap().files > 1);
    crate::restore_backup(&store, &backup, &|_, _| {}, &fine).unwrap();
    drop(store);
    let store = Store::open(folder.path()).unwrap();
    assert_eq!(told(&store, id), before);
}
