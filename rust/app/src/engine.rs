//! Slow work, kept off the window's thread: copying files in, and running jobs.

use std::{
    fs::File,
    mem,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{Sender, channel},
    },
    thread::{self, JoinHandle},
};
use studio_core::{Error, JobId, Store};
use studio_import::{IMPORT, Worker, import, queue_import, save_import};
use studio_mesh::Unit;

/// Asks the window to draw again. Called from other threads.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Engine {
    pub store: Arc<Store>,
    shared: Arc<Shared>,
    /// `None` once it's closing.
    files: Option<Sender<(PathBuf, Unit)>>,
    jobs: Option<Sender<()>>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    wake: Wake,
    changes: AtomicU64,
    problems: Mutex<Vec<String>>,
}

impl Shared {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Release);
        (self.wake)();
    }

    fn problem(&self, text: String) {
        let mut problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        problems.push(text);
        drop(problems);
        self.changed();
    }
}

impl Engine {
    pub fn start(store: Store, worker: Worker, wake: Wake) -> Self {
        let store = Arc::new(store);
        let shared = Arc::new(Shared {
            wake,
            changes: AtomicU64::new(1),
            problems: Mutex::default(),
        });
        let (files, new_files) = channel::<(PathBuf, Unit)>();
        let (jobs, new_jobs) = channel::<()>();
        // Jobs may be waiting from last time.
        let _ = jobs.send(());

        let copy = {
            let (store, shared, jobs) = (store.clone(), shared.clone(), jobs.clone());
            thread::spawn(move || {
                for (path, unit) in new_files {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let queued = File::open(&path)
                        .map_err(Error::from)
                        .and_then(|mut file| queue_import(&store, &mut file, &name, unit));
                    match queued {
                        Ok(_) => {
                            shared.changed();
                            let _ = jobs.send(());
                        }
                        Err(error) => shared.problem(format!("{name}: {error}")),
                    }
                }
            })
        };
        let run = {
            let (store, shared) = (store.clone(), shared.clone());
            thread::spawn(move || {
                for () in new_jobs {
                    loop {
                        let started = |job: &studio_core::RunningJob<'_>| {
                            shared.changed();
                            match job.job.kind.as_str() {
                                IMPORT => import(&store, job, &worker),
                                _ => Err(Error::Job("This Studio can't run that job.".to_owned())),
                            }
                        };
                        match store.run_next_job(started, save_import) {
                            Ok(Some(_)) => shared.changed(),
                            Ok(None) => break,
                            Err(error) => {
                                shared.problem(error.to_string());
                                break;
                            }
                        }
                    }
                }
            })
        };
        Self {
            store,
            shared,
            files: Some(files),
            jobs: Some(jobs),
            threads: vec![copy, run],
        }
    }

    /// Goes up whenever saved data may have changed, so the window knows to read it again.
    pub fn changes(&self) -> u64 {
        self.shared.changes.load(Ordering::Acquire)
    }

    /// Call this after saving something from the window.
    pub fn changed(&self) {
        self.shared.changed();
    }

    /// Copies a file into the library and reads it in the background.
    pub fn import(&self, path: PathBuf, unit: Unit) {
        if let Some(files) = &self.files {
            // This fails only if the thread is gone, and that only happens while closing.
            let _ = files.send((path, unit));
        }
    }

    pub fn cancel(&self, job: JobId) {
        match self.store.cancel_job(job) {
            Ok(_) => self.shared.changed(),
            Err(error) => self.shared.problem(error.to_string()),
        }
    }

    /// Problems since the last call that aren't recorded with a job.
    pub fn take_problems(&self) -> Vec<String> {
        let problems = &self.shared.problems;
        mem::take(&mut problems.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Engine {
    /// Stops the work, so the data folder is free as soon as the window closes.
    fn drop(&mut self) {
        self.store.close_jobs();
        self.files = None;
        self.jobs = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
