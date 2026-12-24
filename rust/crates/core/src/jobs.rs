//! Background jobs. Those of one kind run one at a time, oldest first. Different kinds don't wait
//! for each other.
//!
//! A job works in its own folder and changes nothing else. Its results and its "completed"
//! mark are then saved together, so stopping at any moment leaves either all of it or none.

use crate::{Changes, Error, JobId, Store, create_private_dir, read_json};
use rusqlite::{Connection, OptionalExtension as _, Row};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, atomic::Ordering},
};

/// How many times a job may start before we stop retrying after interruptions.
pub const MAX_ATTEMPTS: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl JobState {
    fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// The table only allows these five.
    pub(crate) fn named(name: &str) -> Self {
        match name {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "completed" => Self::Completed,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: JobId,
    pub kind: String,
    pub state: JobState,
    pub payload: Value,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub cancel_requested: bool,
    pub attempts: i64,
    pub created_at: String,
    /// When it was queued, started or ended last.
    pub updated_at: String,
}

/// What a job sees while it works.
pub struct RunningJob<'a> {
    store: &'a Store,
    pub job: &'a Job,
    /// Private to this job, and deleted when it ends.
    pub folder: &'a Path,
}

impl RunningJob<'_> {
    /// Call this often. It fails with [`Error::Cancelled`] once someone cancels the job, or with
    /// [`Error::Closing`] once Studio is closing.
    pub fn check(&self) -> Result<(), Error> {
        if self.store.closing.load(Ordering::Acquire) {
            return Err(Error::Closing);
        }
        if self.store.job(self.job.id)?.cancel_requested {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

const COLUMNS: &str = "id, kind, state, payload, result, error, cancel_requested, attempts, \
                       created_at, updated_at";

fn read_job(row: &Row<'_>) -> rusqlite::Result<Job> {
    Ok(Job {
        id: JobId(row.get(0)?),
        kind: row.get(1)?,
        state: JobState::named(&row.get::<_, String>(2)?),
        payload: read_json(3, &row.get::<_, String>(3)?)?,
        result: row
            .get::<_, Option<String>>(4)?
            .map(|text| read_json(4, &text))
            .transpose()?,
        error: row.get(5)?,
        cancel_requested: row.get(6)?,
        attempts: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

impl Job {
    /// Whether it's waiting or running.
    pub fn is_unfinished(&self) -> bool {
        matches!(self.state, JobState::Queued | JobState::Running)
    }
}

fn find_jobs(db: &Connection, kind: &str) -> Result<Vec<Job>, Error> {
    let mut query = db.prepare(&format!(
        "SELECT {COLUMNS} FROM jobs WHERE kind = ?1 ORDER BY id"
    ))?;
    let jobs = query.query_map([kind], read_job)?;
    Ok(jobs.collect::<Result<_, _>>()?)
}

fn find_job(db: &Connection, id: JobId) -> Result<Job, Error> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM jobs WHERE id = ?1"),
        [id.0],
        read_job,
    )
    .optional()?
    .ok_or(Error::NotFound("job"))
}

fn finish(
    db: &Connection,
    id: JobId,
    state: JobState,
    result: Option<&Value>,
    error: Option<&str>,
) -> Result<(), Error> {
    db.execute(
        "UPDATE jobs SET state = ?2, result = ?3, error = ?4,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
        (id.0, state.name(), result.map(Value::to_string), error),
    )?;
    Ok(())
}

/// Settles jobs of this kind, or of all kinds, that were left marked as running. Only call this
/// when none of them is active.
pub(crate) fn recover(changes: &Changes<'_>, kind: Option<&str>) -> Result<(), Error> {
    let db = &changes.tx;
    let interrupted: Vec<(i64, bool, i64)> = db
        .prepare(
            "SELECT id, cancel_requested, attempts FROM jobs
             WHERE state = 'running' AND kind = ifnull(?1, kind)",
        )?
        .query_map([kind], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (id, cancel_requested, attempts) in interrupted {
        let (state, error) = if cancel_requested {
            (JobState::Cancelled, None)
        } else if attempts >= MAX_ATTEMPTS {
            let message = "Studio stopped each time it ran this job, so it won't retry by itself.";
            (JobState::Failed, Some(message))
        } else {
            (JobState::Queued, None)
        };
        finish(db, JobId(id), state, None, error)?;
    }
    Ok(())
}

/// Ends everything that's waiting or was running, for a library that didn't get here in one piece.
/// Only call this when nothing is active.
pub(crate) fn cancel_all(changes: &Changes<'_>, reason: &str) -> Result<(), Error> {
    changes.tx.execute(
        "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, error = ?1,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE state IN ('queued', 'running')",
        [reason],
    )?;
    Ok(())
}

/// The kinds of jobs that are running now.
pub(crate) type Active = Mutex<BTreeSet<String>>;

/// Lets the next job of a kind start when this one ends, however it ends.
struct Turn<'a> {
    active: &'a Active,
    kind: &'a str,
}

impl<'a> Turn<'a> {
    /// `None` if one of that kind is running.
    fn take(active: &'a Active, kind: &'a str) -> Option<Self> {
        let mut kinds = active.lock().unwrap_or_else(PoisonError::into_inner);
        // Only made if it's free. Dropping one ends the turn of whoever has it.
        if kinds.insert(kind.to_owned()) {
            Some(Self { active, kind })
        } else {
            None
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut kinds = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        kinds.remove(self.kind);
    }
}

/// A private folder for one task. Deleted when this is dropped.
pub struct WorkFolder(PathBuf);

impl WorkFolder {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkFolder {
    fn drop(&mut self) {
        // If this fails, opening the data folder next time clears it.
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Store {
    /// For slow work that isn't a job.
    pub fn work_folder(&self) -> Result<WorkFolder, Error> {
        let number = self.next_incoming.fetch_add(1, Ordering::Relaxed);
        let folder = WorkFolder(self.root.join("work").join(format!("other-{number}")));
        create_private_dir(&folder.0)?;
        Ok(folder)
    }

    pub fn job(&self, id: JobId) -> Result<Job, Error> {
        find_job(&*self.db()?, id)
    }

    /// Every job of this kind, oldest first.
    pub fn jobs(&self, kind: &str) -> Result<Vec<Job>, Error> {
        find_jobs(&*self.db()?, kind)
    }

    /// Newest first.
    pub fn recent_jobs(&self, limit: u32) -> Result<Vec<Job>, Error> {
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM jobs ORDER BY id DESC LIMIT ?1"
        ))?;
        let jobs = query
            .query_map([limit], read_job)?
            .collect::<Result<_, _>>()?;
        Ok(jobs)
    }

    /// Cancels a waiting job now, or asks a running one to stop. Finished jobs don't change.
    pub fn cancel_job(&self, id: JobId) -> Result<Job, Error> {
        self.save(|changes| {
            let job = find_job(&changes.tx, id)?;
            if matches!(job.state, JobState::Queued | JobState::Running) {
                changes
                    .tx
                    .execute("UPDATE jobs SET cancel_requested = 1 WHERE id = ?1", [id.0])?;
            }
            if job.state == JobState::Queued {
                finish(&changes.tx, id, JobState::Cancelled, None, None)?;
            }
            find_job(&changes.tx, id)
        })
    }

    /// Asks the running job to stop, and starts no more. It runs again the next time this data
    /// folder opens, and closing doesn't count as one of its attempts.
    pub fn close_jobs(&self) {
        self.closing.store(true, Ordering::Release);
    }

    /// Runs the oldest waiting job of this kind and returns how it ended, or `None` if there's
    /// nothing to do or one of that kind is already running.
    ///
    /// `work` does the slow part. `publish` saves its output, together with the job's result.
    pub fn run_next_job<T>(
        &self,
        kind: &str,
        work: impl FnOnce(&RunningJob<'_>) -> Result<T, Error>,
        publish: impl FnOnce(&Changes<'_>, T) -> Result<Value, Error>,
    ) -> Result<Option<Job>, Error> {
        if self.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some(_turn) = Turn::take(&self.active_jobs, kind) else {
            return Ok(None);
        };
        let Some(job) = self.save(|changes| claim(changes, kind))? else {
            return Ok(None);
        };

        // A panic must not leave the job marked as running.
        let outcome = catch_unwind(AssertUnwindSafe(|| self.perform(&job, work, publish)))
            .unwrap_or_else(|_| Err(Error::Job("The job stopped unexpectedly.".to_owned())));
        if let Err(error) = outcome {
            self.save(|changes| {
                let cancelled = find_job(&changes.tx, job.id)?.cancel_requested;
                if cancelled {
                    finish(&changes.tx, job.id, JobState::Cancelled, None, None)
                } else if matches!(error, Error::Closing) {
                    changes.tx.execute(
                        "UPDATE jobs SET attempts = attempts - 1 WHERE id = ?1",
                        [job.id.0],
                    )?;
                    finish(&changes.tx, job.id, JobState::Queued, None, None)
                } else {
                    let message = error.saved_message();
                    finish(&changes.tx, job.id, JobState::Failed, None, Some(&message))
                }
            })?;
        }
        self.job(job.id).map(Some)
    }

    fn perform<T>(
        &self,
        job: &Job,
        work: impl FnOnce(&RunningJob<'_>) -> Result<T, Error>,
        publish: impl FnOnce(&Changes<'_>, T) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        // Closing may have begun while this waited for the database.
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::Closing);
        }
        let folder = WorkFolder(self.root.join("work").join(job.id.0.to_string()));
        create_private_dir(&folder.0)?;
        let output = work(&RunningJob {
            store: self,
            job,
            folder: &folder.0,
        })?;
        self.save(|changes| {
            // Checked inside the same change, so a cancel can't slip in between.
            if find_job(&changes.tx, job.id)?.cancel_requested {
                return Err(Error::Cancelled);
            }
            let result = publish(changes, output)?;
            finish(
                &changes.tx,
                job.id,
                JobState::Completed,
                Some(&result),
                None,
            )
        })
    }
}

fn claim(changes: &Changes<'_>, kind: &str) -> Result<Option<Job>, Error> {
    // None of them is active, so one still marked as running couldn't record how it ended.
    recover(changes, Some(kind))?;
    let next: Option<i64> = changes
        .tx
        .query_row(
            "SELECT id FROM jobs WHERE state = 'queued' AND kind = ?1 ORDER BY id LIMIT 1",
            [kind],
            |row| row.get(0),
        )
        .optional()?;
    let Some(id) = next.map(JobId) else {
        return Ok(None);
    };
    changes.tx.execute(
        "UPDATE jobs SET state = 'running', attempts = attempts + 1,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
        [id.0],
    )?;
    find_job(&changes.tx, id).map(Some)
}

impl Changes<'_> {
    pub fn job(&self, id: JobId) -> Result<Job, Error> {
        find_job(&self.tx, id)
    }

    /// Every job of this kind, oldest first.
    pub fn jobs(&self, kind: &str) -> Result<Vec<Job>, Error> {
        find_jobs(&self.tx, kind)
    }

    /// Forgets a job that has ended.
    pub fn delete_job(&self, id: JobId) -> Result<(), Error> {
        if find_job(&self.tx, id)?.is_unfinished() {
            return Err(Error::Invalid("It hasn't ended yet."));
        }
        self.tx.execute("DELETE FROM jobs WHERE id = ?1", [id.0])?;
        Ok(())
    }

    pub fn queue_job(&self, kind: &str, payload: &Value) -> Result<JobId, Error> {
        self.tx.execute(
            "INSERT INTO jobs (kind, state, payload) VALUES (?1, 'queued', ?2)",
            (kind, payload.to_string()),
        )?;
        Ok(JobId(self.tx.last_insert_rowid()))
    }
}
