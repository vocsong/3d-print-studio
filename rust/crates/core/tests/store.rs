use serde_json::{Value, json};
use std::{fs, path::Path};
use studio_core::{
    AssetId, Details, Error, Filter, JobState, MemorySecrets, Past, ProjectId, ProjectPicture,
    Secret, SecretError, Secrets, Store, SystemSecrets,
};
use tempfile::{TempDir, tempdir};

fn new_store() -> (TempDir, Store) {
    let folder = tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    (folder, store)
}

fn new_project(store: &Store) -> ProjectId {
    store
        .save(|changes| changes.create_project("Bracket", &json!({"size": 1}), &json!({})))
        .unwrap()
}

fn is_empty(folder: &Path) -> bool {
    fs::read_dir(folder).unwrap().next().is_none()
}

#[test]
fn a_second_app_cannot_open_the_same_folder() {
    let (folder, store) = new_store();
    assert!(matches!(Store::open(folder.path()), Err(Error::InUse)));
    drop(store);
    Store::open(folder.path()).unwrap();
}

#[test]
fn the_second_of_two_edits_from_one_revision_is_refused() {
    let (_folder, store) = new_store();
    let id = new_project(&store);
    let edit =
        |size| store.save(|changes| changes.revise(id, 1, &json!({"size": size}), &json!({})));
    assert_eq!(edit(2).unwrap(), 2);
    assert!(matches!(
        edit(3),
        Err(Error::Stale {
            expected: 1,
            current: 2
        })
    ));

    assert_eq!(store.project(id).unwrap().current_revision, 2);
    assert_eq!(store.revision(id, 2).unwrap().scene, json!({"size": 2}));
    assert!(matches!(
        store.revision(id, 3),
        Err(Error::NotFound("revision"))
    ));
}

#[test]
fn many_edits_at_once_let_exactly_one_through() {
    let (_folder, store) = new_store();
    let id = new_project(&store);
    let saved = std::thread::scope(|scope| {
        let edits: Vec<_> = (0..16)
            .map(|n| {
                let store = &store;
                scope.spawn(move || {
                    store.save(|changes| changes.revise(id, 1, &json!({"size": n}), &json!({})))
                })
            })
            .collect();
        edits
            .into_iter()
            .map(|edit| edit.join().unwrap())
            .filter(Result::is_ok)
            .count()
    });
    assert_eq!(saved, 1);
    assert_eq!(store.project(id).unwrap().current_revision, 2);
}

#[test]
fn undo_adds_a_revision_and_keeps_the_others() {
    let (folder, store) = new_store();
    let id = new_project(&store);
    store
        .save(|changes| changes.revise(id, 1, &json!({"size": 2}), &json!({})))
        .unwrap();
    assert_eq!(store.save(|changes| changes.restore(id, 2, 1)).unwrap(), 3);
    drop(store);

    let store = Store::open(folder.path()).unwrap();
    let sizes: Vec<_> = (1..=3)
        .map(|number| store.revision(id, number).unwrap().scene["size"].clone())
        .collect();
    assert_eq!(sizes, [json!(1), json!(2), json!(1)]);
    assert_eq!(store.revision(id, 3).unwrap().parent, Some(2));
}

#[test]
fn a_change_that_fails_part_way_saves_nothing() {
    let (_folder, store) = new_store();
    let result: Result<(), _> = store.save(|changes| {
        changes.create_project("Half done", &json!({}), &json!({}))?;
        Err(Error::Cancelled)
    });
    assert!(result.is_err());
    assert_eq!(store.projects().unwrap(), []);
}

#[test]
fn stored_files_keep_their_bytes_and_damage_is_noticed() {
    let (folder, store) = new_store();
    let bytes = b"solid cube".as_slice();
    let staged = store
        .stage(&mut &*bytes, "C:\\parts\\cube.stl", "original")
        .unwrap();
    let id = store.save(|changes| changes.add_asset(&staged)).unwrap();
    let again = store.stage(&mut &*bytes, "copy.stl", "original").unwrap();
    let copy = store.save(|changes| changes.add_asset(&again)).unwrap();

    let asset = store.asset(id).unwrap();
    assert_eq!(asset.filename, "cube.stl");
    assert_eq!(asset.size, 10);
    // From `printf 'solid cube' | sha256sum`.
    assert_eq!(
        asset.sha256,
        "d3a15aa3cd30cc79123d6a50d2809ed794a452e67fa857bbc7ac343cbfca9971"
    );
    assert_eq!(store.read_asset(id).unwrap(), bytes);
    assert_eq!(store.asset(copy).unwrap().sha256, asset.sha256);

    let (start, rest) = asset.sha256.split_at(2);
    let blob = folder.path().join("assets").join(start).join(rest);
    fs::write(&blob, b"solid cubf").unwrap();
    assert!(matches!(store.read_asset(id), Err(Error::Damaged)));
    assert!(matches!(
        store.stage(&mut &*bytes, "cube.stl", "original"),
        Err(Error::Damaged)
    ));
    fs::remove_file(&blob).unwrap();
    assert!(matches!(store.read_asset(id), Err(Error::Damaged)));
}

#[test]
fn a_file_cannot_be_added_to_another_data_folder() {
    let (_first_folder, first) = new_store();
    let (_second_folder, second) = new_store();
    let staged = first
        .stage(&mut b"abc".as_slice(), "a.stl", "original")
        .unwrap();
    let result = second.save(|changes| changes.add_asset(&staged));
    assert!(matches!(result, Err(Error::NotFound("file"))));
    first.save(|changes| changes.add_asset(&staged)).unwrap();
}

#[test]
fn a_change_can_read_what_it_wrote_but_never_waits_for_itself() {
    let (_folder, store) = new_store();
    let staged = store
        .stage(&mut b"abc".as_slice(), "a.stl", "original")
        .unwrap();
    store
        .save(|changes| {
            let asset = changes.add_asset(&staged)?;
            assert_eq!(changes.read_asset(asset)?, b"abc");
            let project = changes.create_project("New", &json!({"size": 1}), &json!({}))?;
            assert_eq!(changes.project(project)?.title, "New");
            assert_eq!(changes.revision(project, 1)?.scene, json!({"size": 1}));
            let job = changes.queue_job("import", &json!({}))?;
            assert_eq!(changes.job(job)?.state, JobState::Queued);

            assert!(matches!(store.project(project), Err(Error::Nested)));
            assert!(matches!(store.save(|_| Ok(())), Err(Error::Nested)));
            Ok(())
        })
        .unwrap();
    assert_eq!(store.projects().unwrap().len(), 1);
}

#[test]
fn a_failed_job_never_saves_text_from_other_libraries() {
    let (folder, store) = new_store();
    let key = "sk-TEST-KEY-12345678";
    let leaks: [fn(&str) -> Error; 2] = [
        |key| std::io::Error::other(format!("refused: {key}")).into(),
        |key| {
            serde_json::from_str::<u8>(&format!("\"{key}\""))
                .unwrap_err()
                .into()
        },
    ];
    for leak in leaks {
        store.save(|c| c.queue_job("search", &json!({}))).unwrap();
        let job = store
            .run_next_job("search", |_| Err::<(), _>(leak(key)), |_, ()| Ok(json!(1)))
            .unwrap()
            .unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(!job.error.unwrap().contains(key));
    }
    for name in ["studio.sqlite3", "studio.sqlite3-wal"] {
        let bytes = fs::read(folder.path().join(name)).unwrap();
        assert!(
            !bytes.windows(key.len()).any(|part| part == key.as_bytes()),
            "{name}"
        );
    }
}

#[test]
fn jobs_run_in_order_and_save_their_results() {
    let (folder, store) = new_store();
    let first = store
        .save(|c| c.queue_job("import", &json!({"n": 1})))
        .unwrap();
    let second = store
        .save(|c| c.queue_job("import", &json!({"n": 2})))
        .unwrap();
    for id in [first, second] {
        let job = store
            .run_next_job(
                "import",
                |running| {
                    fs::write(running.folder.join("part.tmp"), b"working")?;
                    // Only one job runs at a time.
                    assert_eq!(
                        store.run_next_job("import", |_| Ok(()), |_, ()| Ok(json!(null)))?,
                        None
                    );
                    Ok(running.job.payload["n"].clone())
                },
                |changes, n| {
                    let project = changes.create_project("Imported", &n, &json!({}))?;
                    Ok(json!({"project": project.0}))
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            (job.id, job.state, job.attempts),
            (id, JobState::Completed, 1)
        );
        let project = ProjectId(job.result.unwrap()["project"].as_i64().unwrap());
        assert_eq!(store.revision(project, 1).unwrap().scene, job.payload["n"]);
    }
    assert_eq!(
        store
            .run_next_job("import", |_| Ok(()), |_, ()| Ok(json!(null)))
            .unwrap(),
        None
    );
    assert!(is_empty(&folder.path().join("work")));
}

#[test]
fn a_job_that_fails_or_panics_saves_nothing_and_the_next_one_runs() {
    let (_folder, store) = new_store();
    for _ in 0..4 {
        store.save(|c| c.queue_job("edit", &json!({}))).unwrap();
    }
    let failed = store
        .run_next_job(
            "edit",
            |_| Err::<(), _>(Error::Job("No solid in the file.".into())),
            |_, ()| Ok(json!(1)),
        )
        .unwrap()
        .unwrap();
    assert_eq!(failed.state, JobState::Failed);
    assert_eq!(failed.error.as_deref(), Some("No solid in the file."));

    let panicked = store
        .run_next_job(
            "edit",
            |_| -> Result<(), Error> { panic!("test panic") },
            |_, ()| Ok(json!(1)),
        )
        .unwrap()
        .unwrap();
    assert_eq!(panicked.state, JobState::Failed);

    let publish = |changes: &studio_core::Changes<'_>, ()| -> Result<Value, Error> {
        changes.create_project("Half done", &json!({}), &json!({}))?;
        Err(Error::DiskFull)
    };
    let unsaved = store
        .run_next_job("edit", |_| Ok(()), publish)
        .unwrap()
        .unwrap();
    assert_eq!(unsaved.state, JobState::Failed);
    assert_eq!(store.projects().unwrap(), []);

    let last = store
        .run_next_job("edit", |_| Ok(()), |_, ()| Ok(json!(1)))
        .unwrap()
        .unwrap();
    assert_eq!(last.state, JobState::Completed);
}

#[test]
fn cancelling_stops_waiting_and_running_jobs_but_not_finished_ones() {
    let (_folder, store) = new_store();
    let queue = || store.save(|c| c.queue_job("slice", &json!({}))).unwrap();
    let waiting = queue();
    assert_eq!(
        store.cancel_job(waiting).unwrap().state,
        JobState::Cancelled
    );

    let noticed = queue();
    let job = store
        .run_next_job(
            "slice",
            |running| {
                running.check()?;
                store.cancel_job(noticed)?;
                running.check()
            },
            |_, ()| Ok(json!(1)),
        )
        .unwrap()
        .unwrap();
    assert_eq!((job.state, job.error), (JobState::Cancelled, None));

    // Even if the work never checks, its output isn't saved.
    let ignored = queue();
    let job = store
        .run_next_job(
            "slice",
            |_| store.cancel_job(ignored).map(|_| ()),
            |changes, ()| {
                changes
                    .create_project("Too late", &json!({}), &json!({}))
                    .map(|_| json!(1))
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert_eq!(store.projects().unwrap(), []);

    let done = queue();
    store
        .run_next_job("slice", |_| Ok(()), |_, ()| Ok(json!(1)))
        .unwrap();
    let job = store.cancel_job(done).unwrap();
    assert_eq!(
        (job.state, job.cancel_requested),
        (JobState::Completed, false)
    );
}

fn check_secrets(secrets: &dyn Secrets) {
    let name = "printer-access-code";
    assert_eq!(secrets.get(name), Ok(None));
    for value in ["12345678", "replaced \u{1f511}"] {
        secrets.set(name, &Secret::new(value.into())).unwrap();
        assert_eq!(secrets.get(name).unwrap().unwrap().reveal(), value);
    }
    secrets.delete(name).unwrap();
    assert_eq!(secrets.get(name), Ok(None));
    secrets.delete(name).unwrap();
}

#[test]
fn secrets_are_kept_in_memory_for_tests() {
    check_secrets(&MemorySecrets::default());
}

/// Uses the real Keychain or Credential Manager, under a name no installed app uses.
#[test]
fn secrets_are_kept_in_the_system_store() {
    let service = format!("vocs-3d-studio-test-{}", std::process::id());
    check_secrets(&SystemSecrets::new(&service));
}

/// Windows keeps at most 2,560 bytes. macOS has no such limit.
#[test]
fn a_key_that_is_too_long_is_refused_or_kept_whole() {
    let secrets = SystemSecrets::new(&format!("vocs-3d-studio-long-{}", std::process::id()));
    let long = Secret::new("k".repeat(5000));
    match secrets.set("key", &long) {
        Err(error) => assert_eq!(error, SecretError::TooLong),
        Ok(()) => assert_eq!(secrets.get("key"), Ok(Some(long))),
    }
    secrets.delete("key").unwrap();
}

#[test]
fn printing_a_secret_hides_it() {
    let secret = Secret::new("12345678".into());
    assert_eq!(
        format!("{secret:?} {:?}", Some(&secret)),
        "Secret(hidden) Some(Secret(hidden))"
    );
}

#[test]
fn a_job_waiting_for_the_database_does_not_start_after_closing() {
    let (_folder, store) = new_store();
    let id = store
        .save(|changes| changes.queue_job("slow", &json!({})))
        .unwrap();
    std::thread::scope(|scope| {
        let runner = store.save(|_| {
            // This change holds the database, so the runner can't get past taking the job.
            let runner = scope.spawn(|| {
                store.run_next_job(
                    "slow",
                    |_| -> Result<(), Error> { panic!("it ran") },
                    |_, ()| Ok(json!({})),
                )
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            store.close_jobs();
            Ok(runner)
        });
        runner.unwrap().join().unwrap().unwrap();
    });
    let job = store.job(id).unwrap();
    assert_eq!(
        (job.state, job.attempts, job.error),
        (JobState::Queued, 0, None)
    );
}

#[test]
fn closing_puts_the_running_job_back_without_using_up_an_attempt() {
    let folder = tempdir().unwrap();
    for _ in 0..5 {
        let store = Store::open(folder.path()).unwrap();
        if store.recent_jobs(1).unwrap().is_empty() {
            store
                .save(|changes| changes.queue_job("slow", &json!({})))
                .unwrap();
        }
        let job = store.run_next_job(
            "slow",
            |job| {
                job.check()?;
                store.close_jobs();
                job.check()
            },
            |_, ()| Ok(json!({})),
        );
        let job = job.unwrap().unwrap();
        assert_eq!((job.state, job.attempts), (JobState::Queued, 0));
        // Nothing starts while closing.
        let next = store.run_next_job("slow", |_| Ok(()), |_, ()| Ok(json!({})));
        assert_eq!(next.unwrap(), None);
    }
    let store = Store::open(folder.path()).unwrap();
    let job = store.run_next_job("slow", |job| job.check(), |_, ()| Ok(json!({})));
    assert_eq!(job.unwrap().unwrap().state, JobState::Completed);
}

/// The scenes are just numbers here, so each step is easy to follow.
#[test]
fn undo_and_redo_walk_through_the_changes_and_survive_a_restart() {
    let folder = tempdir().unwrap();
    let mut store = Store::open(folder.path()).unwrap();
    let id = store
        .save(|changes| changes.create_project("P", &json!(1), &json!({"operation": "create"})))
        .unwrap();
    let latest = |store: &Store| {
        let project = store.project(id).unwrap();
        let scene = store.revision(id, project.current_revision).unwrap().scene;
        (project.current_revision, scene.as_i64().unwrap())
    };
    let edit = |store: &Store, scene: i64| {
        let (now, _) = latest(store);
        let operation = json!({"operation": "edit"});
        store
            .save(|changes| changes.revise(id, now, &json!(scene), &operation))
            .unwrap();
    };
    let step = |store: &Store, undo: bool| {
        let (now, _) = latest(store);
        let moved = store.save(|changes| {
            if undo {
                changes.undo(id, now)
            } else {
                changes.redo(id, now)
            }
        });
        moved.ok().map(|_| latest(store).1)
    };
    for scene in [2, 3, 4] {
        edit(&store, scene);
    }
    let check = |store: &mut Store, steps: &[(bool, Option<i64>)]| {
        for (number, (undo, expected)) in steps.iter().enumerate() {
            assert_eq!(step(store, *undo), *expected, "step {number}");
        }
    };
    const U: bool = true;
    const R: bool = false;
    check(
        &mut store,
        &[
            (R, None),
            (U, Some(3)),
            (U, Some(2)),
            (R, Some(3)),
            (U, Some(2)),
        ],
    );
    drop(store);
    store = Store::open(folder.path()).unwrap();
    check(
        &mut store,
        &[
            (U, Some(1)),
            (U, None),
            (R, Some(2)),
            (R, Some(3)),
            (R, Some(4)),
            (R, None),
        ],
    );
    check(
        &mut store,
        &[(U, Some(3)), (R, Some(4)), (U, Some(3)), (U, Some(2))],
    );
    // A new change ends the chance to redo, but not to undo.
    edit(&store, 5);
    check(
        &mut store,
        &[
            (R, None),
            (U, Some(2)),
            (U, Some(1)),
            (R, Some(2)),
            (R, Some(5)),
            (R, None),
        ],
    );
    // Going back to a version from the list can itself be undone.
    let (now, _) = latest(&store);
    store.save(|changes| changes.restore(id, now, 4)).unwrap();
    assert_eq!(latest(&store).1, 4);
    check(
        &mut store,
        &[
            (U, Some(5)),
            (U, Some(2)),
            (R, Some(5)),
            (R, Some(4)),
            (R, None),
        ],
    );

    let steps = store.steps(id).unwrap();
    assert!(steps.undo.is_some() && steps.redo.is_none());
    let versions = store.versions(id, 3).unwrap();
    let (now, _) = latest(&store);
    let numbers: Vec<_> = versions.iter().map(|version| version.number).collect();
    assert_eq!(numbers, [now, now - 1, now - 2]);
    assert_eq!(versions[0].operation["operation"], "redo");
    // Based on an older version, so it's refused.
    let late = store.save(|changes| changes.undo(id, now - 1));
    assert!(matches!(late, Err(Error::Stale { .. })));
}

/// Undoing used to look further back each time.
/// A project from another library keeps its versions as they were.
#[test]
fn a_project_can_come_with_a_past() {
    let (_folder, store) = new_store();
    let id = new_project(&store);
    let change = |changes: &studio_core::Changes<'_>| {
        changes.revise(id, 1, &json!({"size": 2}), &json!({"operation": "edit"}))?;
        changes.undo(id, 2)
    };
    store.save(change).unwrap();
    let mut past = store.past(id).unwrap();
    past[0].created_at = "2025-01-02T03:04:05.678Z".to_owned();
    past[1].created_at = "yesterday".to_owned();
    let details = Details {
        title: " Shelf ".to_owned(),
        collection: Some("Home".to_owned()),
        tags: vec!["wood".to_owned()],
    };
    let bring = |past: &[Past]| store.save(|changes| changes.bring_project(&details, past));
    let there = bring(&past).unwrap();
    let project = store.project(there).unwrap();
    assert_eq!((&project.title[..], project.current_revision), ("Shelf", 3));
    assert_eq!(project.tags, ["wood"]);
    let found = store.past(there).unwrap();
    assert_eq!(found[0], past[0]);
    // What isn't a time counts as new, and everything else about it stays.
    assert_eq!(found[1].created_at.len(), past[0].created_at.len());
    assert_eq!(found[1].operation, past[1].operation);
    assert_eq!(found[2], past[2]);
    assert_eq!(store.steps(there).unwrap(), store.steps(id).unwrap());
    let redone = store.save(|changes| changes.redo(there, 3)).unwrap();
    assert_eq!(
        store.revision(there, redone).unwrap().scene,
        json!({"size": 2})
    );

    // Undo and redo have to lead somewhere.
    let before = store.projects().unwrap().len();
    for operation in [
        json!({"operation": "undo", "revision": 3, "undid": 2}),
        json!({"operation": "undo", "revision": 1}),
        json!({"operation": "undo", "revision": 0, "undid": 1}),
        json!({"operation": "redo", "revision": 4, "next": null}),
        json!({"operation": "redo", "revision": 1, "next": 2}),
        json!({"operation": "redo", "revision": 1, "next": "3"}),
    ] {
        past[2].operation = operation.clone();
        assert!(bring(&past).is_err(), "{operation}");
    }
    assert!(bring(&[]).is_err());
    assert_eq!(store.projects().unwrap().len(), before);
}

#[test]
fn a_project_leaves_the_library_for_the_bin_and_can_come_back() {
    let (_folder, store) = new_store();
    let add = |title: &str, collection: &str, tag: &str| {
        let id = new_project(&store);
        let details = Details {
            title: title.to_owned(),
            collection: Some(collection.to_owned()),
            tags: vec![tag.to_owned()],
        };
        store.save(|c| c.set_details(id, 1, &details)).unwrap();
        id
    };
    let [lamp, shelf, owl] = [
        add("Lamp", "Home", "light"),
        add("Shelf", "Home", "wood"),
        add("Owl", "Toys", "bird"),
    ];
    let library = |text: &str| {
        let filter = Filter {
            text: text.to_owned(),
            ..Filter::default()
        };
        let shelf = store.library(&filter, 100).unwrap();
        shelf.projects.iter().map(|p| p.id).collect::<Vec<_>>()
    };
    let bin = || -> Vec<_> { store.bin().unwrap().iter().map(|p| p.id).collect() };
    let put = |id| store.save(|c| c.put_in_bin(id)).unwrap();
    let before = store.project(lamp).unwrap();
    put(lamp);
    let since = store.project(lamp).unwrap().binned_at.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    put(owl);
    // Doing it twice changes nothing.
    put(lamp);
    assert_eq!(store.project(lamp).unwrap().binned_at.unwrap(), since);
    assert_eq!((library(""), bin()), (vec![shelf], vec![owl, lamp]));
    assert!(library("lamp").is_empty());
    let labels = store.labels().unwrap();
    assert_eq!(
        (&labels.collections[..], &labels.tags[..]),
        (&["Home".to_owned()][..], &["wood".to_owned()][..])
    );
    // Nothing about it is gone.
    assert_eq!(store.revision(lamp, 1).unwrap().scene, json!({"size": 1}));

    store.save(|c| c.take_out_of_bin(lamp)).unwrap();
    // It's where it was, with the same details.
    assert_eq!(store.project(lamp).unwrap(), before);
    assert_eq!((library(""), bin()), (vec![shelf, lamp], vec![owl]));

    // Only what's in the bin can be deleted.
    let delete = |id| store.save(|c| c.delete_project(id));
    assert!(matches!(delete(lamp), Err(Error::Invalid(_))));
    delete(owl).unwrap();
    assert!(bin().is_empty());
    for gone in [
        store.project(owl).map(drop),
        store.revision(owl, 1).map(drop),
        delete(owl),
        store.save(|c| c.put_in_bin(owl)),
        store.save(|c| c.take_out_of_bin(owl)),
    ] {
        assert!(matches!(gone, Err(Error::NotFound(_))));
    }
    assert_eq!(store.projects().unwrap().len(), 2);
    // Its number isn't used again, so nothing that still names it means another project.
    assert!(new_project(&store) > owl);
}

#[test]
fn a_project_has_one_picture_as_long_as_it_is_there() {
    let (_folder, store) = new_store();
    let id = new_project(&store);
    assert_eq!(store.picture(id).unwrap(), None);
    let picture = |revision, file: Option<&[u8]>| ProjectPicture {
        revision,
        file: file.map(<[u8]>::to_vec),
    };
    let before = store.state().unwrap();
    for new in [
        picture(1, Some(b"one")),
        picture(2, Some(b"two")),
        picture(3, None),
    ] {
        store.save(|c| c.save_picture(id, &new)).unwrap();
        assert_eq!(store.picture(id).unwrap(), Some(new));
    }
    // It says nothing new about the library.
    assert_eq!(store.state().unwrap(), before);
    store
        .save(|c| {
            c.put_in_bin(id)?;
            c.delete_project(id)
        })
        .unwrap();
    assert_eq!(store.picture(id).unwrap(), None);
    let late = store.save(|c| c.save_picture(id, &picture(4, None)));
    assert!(matches!(late, Err(Error::NotFound(_))));
}

#[test]
fn a_job_can_only_be_forgotten_once_it_has_ended() {
    let (_folder, store) = new_store();
    let queue = || store.save(|c| c.queue_job("slice", &json!({}))).unwrap();
    let (first, second) = (queue(), queue());
    let delete = |id| store.save(|c| c.delete_job(id));
    assert!(matches!(delete(first), Err(Error::Invalid(_))));
    let work = |job: &studio_core::RunningJob<'_>| {
        assert!(matches!(delete(job.job.id), Err(Error::Invalid(_))));
        Ok(())
    };
    let ran = store.run_next_job("slice", work, |_, ()| Ok(json!({})));
    assert_eq!(ran.unwrap().unwrap().id, first);
    delete(first).unwrap();
    assert!(matches!(delete(first), Err(Error::NotFound(_))));
    let left: Vec<_> = store.jobs("slice").unwrap().iter().map(|j| j.id).collect();
    assert_eq!(left, [second]);
    assert!(store.jobs("import").unwrap().is_empty());
    assert!(queue() > second);
}

#[test]
fn undo_takes_no_longer_after_thousands_of_changes() {
    let (_folder, store) = new_store();
    let id = new_project(&store);
    let cycle = |times: i64| {
        store
            .save(|changes| {
                for _ in 0..times {
                    let now = changes.project(id)?.current_revision;
                    let edited = changes.revise(id, now, &json!(now), &json!({}))?;
                    let undone = changes.undo(id, edited)?;
                    let redone = changes.redo(id, undone)?;
                    changes.undo(id, redone)?;
                }
                Ok(())
            })
            .unwrap();
    };
    let time = || {
        let started = std::time::Instant::now();
        for _ in 0..200 {
            let steps = store.steps(id).unwrap();
            assert!(steps.undo.is_none() && steps.redo.is_some());
        }
        started.elapsed()
    };
    cycle(10);
    let few = time();
    cycle(3000);
    let many = time();
    assert!(
        many < few * 5 + std::time::Duration::from_millis(50),
        "{few:?}, then {many:?}"
    );
}

/// Slicing can take minutes, and an import shouldn't have to wait for that.
#[test]
fn files_of_one_kind_are_listed_newest_first() {
    let (_folder, store) = new_store();
    let add = |name: &str, kind: &str| {
        let staged = store.stage(&mut name.as_bytes(), name, kind).unwrap();
        store.save(|c| c.add_asset(&staged)).unwrap()
    };
    let first = add("a.gcode", "print-file");
    add("model.stl", "original");
    let (second, third) = (add("b.gcode", "print-file"), add("c.gcode", "print-file"));
    let ids = |limit: u32| -> Vec<AssetId> {
        let files = store.recent_assets("print-file", limit).unwrap();
        files.iter().map(|file| file.id).collect()
    };
    assert_eq!(ids(10), [third, second, first]);
    assert_eq!(ids(2), [third, second]);
    assert_eq!(store.recent_assets("slice", 10).unwrap(), []);
    let file = &store.recent_assets("print-file", 1).unwrap()[0];
    assert_eq!((&file.filename[..], file.size), ("c.gcode", 7));
    assert!(file.created_at.ends_with('Z') && file.created_at.len() == 24);
}

#[test]
fn different_kinds_of_jobs_do_not_wait_for_each_other() {
    let (_folder, store) = new_store();
    let queue = |kind: &str| store.save(|c| c.queue_job(kind, &json!({}))).unwrap();
    let (slow, quick, next) = (queue("slow"), queue("quick"), queue("slow"));
    let run = |kind: &str| store.run_next_job(kind, |_| Ok(()), |_, ()| Ok(json!({})));
    let ended = store.run_next_job(
        "slow",
        |running| {
            assert_eq!(running.job.id, slow);
            // Another one of the same kind waits. The quick one doesn't, and leaves this one alone.
            assert_eq!(run("slow")?, None);
            assert_eq!(
                run("quick")?.map(|job| (job.id, job.state)),
                Some((quick, JobState::Completed))
            );
            assert_eq!(store.job(slow)?.state, JobState::Running);
            Ok(())
        },
        |_, ()| Ok(json!({})),
    );
    assert_eq!(ended.unwrap().unwrap().state, JobState::Completed);
    assert_eq!(run("quick").unwrap(), None);
    assert_eq!(run("slow").unwrap().unwrap().id, next);
}
