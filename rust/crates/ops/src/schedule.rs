//! Backups that Studio makes by itself, every day or every week.

use crate::{BACKUP_ENDING, BackupFacts, Check, Progress, refuse, write_backup};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use studio_core::{Changes, Error, Store, delete_unfinished};

/// What the user wants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Where they go.
    pub folder: PathBuf,
    /// How many days from one to the next.
    pub days: u32,
    /// How many of them stay.
    pub keep: usize,
}

/// What came of it so far.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct Done {
    /// When it was last looked after, in seconds since 1970.
    at: i64,
    /// What the library was like then.
    state: String,
    /// The backups that this library made in the folder, the oldest first. Only these are ever
    /// deleted.
    made: Vec<String>,
}

const PLAN: &str = "backup.plan";
const DONE: &str = "backup.done";
const DAY: i64 = 86_400;

pub fn backup_plan(store: &Store) -> Result<Option<Plan>, Error> {
    Ok(store.setting::<Option<Plan>>(PLAN)?.flatten())
}

/// Starts, changes or stops it. Backups that are there stay.
pub fn plan_backups(changes: &Changes<'_>, plan: Option<&Plan>) -> Result<(), Error> {
    let before = changes.setting::<Option<Plan>>(PLAN)?.flatten();
    let folder = |plan: Option<&Plan>| plan.map(|plan| plan.folder.clone());
    if folder(before.as_ref()) != folder(plan) {
        // What's in another folder isn't deleted from here any more.
        changes.save_setting(DONE, &Done::default())?;
    }
    if plan.is_some_and(|plan| plan.folder.to_str().is_none()) {
        return Err(refuse("That folder has a name that Studio can't use."));
    }
    changes.save_setting(PLAN, &plan)
}

/// When Studio last made one, or saw that there was nothing new. In seconds since 1970.
pub fn last_backup(store: &Store) -> Result<Option<i64>, Error> {
    let done: Option<Done> = store.setting(DONE)?;
    Ok(done.map(|done| done.at).filter(|at| *at > 0))
}

/// Whether it's time for the next one. `now` is in seconds since 1970.
pub fn is_backup_due(store: &Store, now: i64) -> Result<bool, Error> {
    let Some(plan) = backup_plan(store)? else {
        return Ok(false);
    };
    let since = last_backup(store)?.map(|last| now - last);
    // A clock that was wrong before mustn't stop it for years.
    Ok(since.is_none_or(|since| since < 0 || since >= i64::from(plan.days) * DAY))
}

/// Makes the next one, and deletes the oldest ones of its own that are too many. If nothing changed
/// since the last one, there's no need for another, and it says `None`.
pub fn back_up(
    store: &Store,
    now: i64,
    progress: Progress<'_>,
    check: Check<'_>,
) -> Result<Option<BackupFacts>, Error> {
    let plan = backup_plan(store)?.ok_or(Error::NotFound("plan"))?;
    if !plan.folder.is_dir() {
        return Err(refuse(&format!(
            "The folder for backups isn't there: {}. Is its drive connected?",
            plan.folder.display()
        )));
    }
    let mut done: Done = store.setting(DONE)?.unwrap_or_default();
    // Somebody may have deleted or moved them.
    done.made.retain(|name| plan.folder.join(name).is_file());
    let state = store.state()?;
    if done.state == state && !done.made.is_empty() {
        done.at = now;
        store.save(|changes| changes.save_setting(DONE, &done))?;
        return Ok(None);
    }
    // One can be as large as the library.
    delete_unfinished(&plan.folder);
    let name = format!(
        "Vocs 3D Studio automatic {}.{BACKUP_ENDING}",
        store.local_time()?
    );
    let facts = write_backup(store, &plan.folder.join(&name), progress, check)?;
    done.made.push(name);
    (done.at, done.state) = (now, state);
    // Before anything is deleted, so that the new one is never forgotten.
    store.save(|changes| changes.save_setting(DONE, &done))?;
    let spare = done.made.len().saturating_sub(plan.keep.max(1));
    let mut position = 0;
    done.made.retain(|name| {
        position += 1;
        // One that can't be deleted now is tried again next time.
        position > spare || fs::remove_file(plan.folder.join(name)).is_err()
    });
    store.save(|changes| changes.save_setting(DONE, &done))?;
    Ok(Some(facts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{look_at_backup, project::tests::fine};
    use serde_json::json;
    use tempfile::tempdir;

    fn change(store: &Store) {
        store
            .save(|c| c.create_project("Lamp", &json!({}), &json!({})))
            .unwrap();
    }

    fn names(plan: &Plan) -> Vec<String> {
        let files = fs::read_dir(&plan.folder).unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    #[test]
    fn it_makes_one_when_it_is_time_and_something_changed() {
        let (library, place) = (tempdir().unwrap(), tempdir().unwrap());
        let store = Store::open(library.path()).unwrap();
        change(&store);
        let mut now = 1_798_107_630;
        assert!(!is_backup_due(&store, now).unwrap());
        assert!(back_up(&store, now, &|_, _| {}, &fine).is_err());
        let plan = Plan {
            folder: place.path().to_owned(),
            days: 7,
            keep: 2,
        };
        let set = |plan: Option<&Plan>| store.save(|c| plan_backups(c, plan)).unwrap();
        set(Some(&plan));
        assert_eq!(backup_plan(&store).unwrap().as_ref(), Some(&plan));
        assert_eq!(last_backup(&store).unwrap(), None);
        // The computer went off in the middle of one. The other one may still be going on.
        let halves =
            [".studio-export-old", ".studio-export-new"].map(|name| place.path().join(name));
        for half in &halves {
            fs::write(half, "half").unwrap();
        }
        let old = fs::File::options().write(true).open(&halves[0]).unwrap();
        let day = std::time::Duration::from_secs(DAY as u64 + 60);
        old.set_modified(std::time::SystemTime::now() - day)
            .unwrap();
        drop(old);
        // The user's own files there are none of its business.
        let mine = [
            "Vocs 3D Studio 2026-01-01.studio-backup",
            "Vocs 3D Studio automatic 2020-01-01 00.00.00.studio-backup",
        ];
        for name in mine {
            fs::write(place.path().join(name), "mine").unwrap();
        }
        let run = |now: i64| back_up(&store, now, &|_, _| {}, &fine).unwrap();
        let mut seen = Vec::new();
        for turn in 0..4 {
            assert!(is_backup_due(&store, now).unwrap(), "{turn}");
            let facts = run(now).unwrap();
            assert_eq!(
                halves.each_ref().map(|half| half.exists()),
                [false, turn == 0]
            );
            let _ = fs::remove_file(&halves[1]);
            assert_eq!(facts.projects, turn + 1);
            assert_eq!(last_backup(&store).unwrap(), Some(now));
            assert!(!is_backup_due(&store, now + 7 * DAY - 1).unwrap());
            let mut all = names(&plan);
            all.retain(|name| !mine.contains(&&name[..]));
            assert_eq!(all.len() as u64, 2.min(turn + 1));
            // The newest ones stay.
            assert!(turn == 0 || all.contains(seen.last().unwrap()));
            all.retain(|name| !seen.contains(name));
            let [new] = &all[..] else { panic!("{all:?}") };
            assert_eq!(look_at_backup(&place.path().join(new)).unwrap(), facts);
            seen.push(new.clone());
            now += 7 * DAY;
            change(&store);
            // Their names have seconds in them.
            std::thread::sleep(std::time::Duration::from_millis(1100));
        }
        let before = names(&plan);
        assert!(run(now).is_some());
        // Nothing changed since then, so the one that's there is good enough.
        now += 7 * DAY;
        assert!(is_backup_due(&store, now).unwrap() && run(now).is_none());
        assert!(!is_backup_due(&store, now).unwrap());
        assert_eq!(names(&plan).len(), before.len());
        assert!(mine.iter().all(|name| place.path().join(name).exists()));
        // Unless somebody deleted it.
        for name in names(&plan) {
            fs::remove_file(place.path().join(name)).unwrap();
        }
        assert!(run(now + 7 * DAY).is_some());
        // The clock was wrong.
        assert!(is_backup_due(&store, now - 900 * DAY).unwrap());
        set(None);
        assert!(!is_backup_due(&store, now + 900 * DAY).unwrap());
        assert_eq!(names(&plan).len(), 1);
    }

    #[test]
    fn it_says_so_if_there_is_no_place_for_it() {
        let (library, place) = (tempdir().unwrap(), tempdir().unwrap());
        let store = Store::open(library.path()).unwrap();
        change(&store);
        let away = Plan {
            folder: place.path().join("away"),
            days: 1,
            keep: 3,
        };
        store.save(|c| plan_backups(c, Some(&away))).unwrap();
        let try_it = |check: Check<'_>| back_up(&store, 1000, &|_, _| {}, check);
        let error = try_it(&fine).unwrap_err().to_string();
        assert!(error.contains("isn't there") && error.contains("away"));
        // It doesn't make the folder, because the drive could come back.
        assert!(!away.folder.exists());
        assert!(is_backup_due(&store, 1000).unwrap());
        fs::create_dir(&away.folder).unwrap();
        // Stopped in the middle, it leaves nothing and starts over the next time.
        assert!(try_it(&|| Err(Error::Closing)).is_err());
        assert!(names(&away).is_empty() && is_backup_due(&store, 1000).unwrap());
        assert!(try_it(&fine).unwrap().is_some());

        // Backups in another folder are left alone from now on.
        let other = Plan {
            folder: place.path().join("other"),
            keep: 1,
            ..away.clone()
        };
        fs::create_dir(&other.folder).unwrap();
        store.save(|c| plan_backups(c, Some(&other))).unwrap();
        assert!(try_it(&fine).unwrap().is_some());
        assert_eq!((names(&away).len(), names(&other).len()), (1, 1));
    }
}
