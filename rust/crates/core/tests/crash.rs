//! Kills a real process part-way through a job, then checks what the next start finds.

use serde_json::json;
use std::{
    env, fs,
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use studio_core::{Error, Job, JobState, MAX_ATTEMPTS, Store};
use tempfile::tempdir;

const FOLDER: &str = "STUDIO_CRASH_TEST_FOLDER";
const STOP_AT: &str = "STUDIO_CRASH_TEST_STOP_AT";

fn import(store: &Store, stop_at: &str, ready: Option<&Path>) -> Result<Option<Job>, Error> {
    let stop_here = |point| {
        if stop_at == point {
            fs::write(ready.unwrap(), point).unwrap();
            sleep(Duration::from_secs(120));
        }
    };
    store.run_next_job(
        "import",
        |running| {
            fs::write(running.folder.join("half-written.stl"), b"solid cu")?;
            let staged = store.stage(&mut b"solid cube".as_slice(), "cube.stl", "original")?;
            stop_here("work");
            Ok(staged)
        },
        |changes, staged| {
            let asset = changes.add_asset(&staged)?;
            changes.create_project("Imported", &json!({"asset": asset.0}), &json!({}))?;
            stop_here("publish");
            Ok(json!({"asset": asset.0}))
        },
    )
}

/// The process that gets killed. Does nothing in a normal test run.
#[test]
fn child_process() {
    let (Ok(folder), Ok(stop_at)) = (env::var(FOLDER), env::var(STOP_AT)) else {
        return;
    };
    let folder = Path::new(&folder);
    let store = Store::open(&folder.join("data")).unwrap();
    import(&store, &stop_at, Some(&folder.join("ready"))).unwrap();
}

/// Killed when dropped, so a failing test doesn't leave it running.
struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_child(folder: &Path, stop_at: &str) -> Helper {
    let ready = folder.join("ready");
    let _ = fs::remove_file(&ready);
    let child = Command::new(env::current_exe().unwrap())
        .args(["--exact", "child_process"])
        .env(FOLDER, folder)
        .env(STOP_AT, stop_at)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut child = Helper(child);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.exists() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "the child stopped early"
        );
        assert!(
            Instant::now() < deadline,
            "the child never reached {stop_at}"
        );
        sleep(Duration::from_millis(10));
    }
    child
}

#[test]
fn a_killed_job_saves_nothing_and_then_recovers() {
    for stop_at in ["work", "publish"] {
        let folder = tempdir().unwrap();
        let data = folder.path().join("data");
        let id = Store::open(&data)
            .unwrap()
            .save(|changes| changes.queue_job("import", &json!({})))
            .unwrap();

        let child = start_child(folder.path(), stop_at);
        assert!(matches!(Store::open(&data), Err(Error::InUse)), "{stop_at}");
        drop(child);

        let store = Store::open(&data).unwrap();
        let job = store.job(id).unwrap();
        assert_eq!(
            (job.state, job.attempts),
            (JobState::Queued, 1),
            "{stop_at}"
        );
        assert_eq!(store.projects().unwrap(), [], "{stop_at}");
        assert!(store.asset(studio_core::AssetId(1)).is_err(), "{stop_at}");
        assert_eq!(
            fs::read_dir(data.join("work")).unwrap().count(),
            0,
            "{stop_at}"
        );

        let job = import(&store, "", None).unwrap().unwrap();
        assert_eq!(
            (job.id, job.state, job.attempts),
            (id, JobState::Completed, 2),
            "{stop_at}"
        );
        assert_eq!(store.projects().unwrap().len(), 1, "{stop_at}");
    }
}

#[test]
fn a_job_that_keeps_stopping_the_app_is_not_retried_forever() {
    let folder = tempdir().unwrap();
    let data = folder.path().join("data");
    let id = Store::open(&data)
        .unwrap()
        .save(|changes| changes.queue_job("import", &json!({})))
        .unwrap();
    for _ in 0..MAX_ATTEMPTS {
        drop(start_child(folder.path(), "work"));
    }
    let store = Store::open(&data).unwrap();
    let job = store.job(id).unwrap();
    assert_eq!((job.state, job.attempts), (JobState::Failed, MAX_ATTEMPTS));
    assert!(job.error.is_some());
    assert_eq!(import(&store, "", None).unwrap(), None);
}
