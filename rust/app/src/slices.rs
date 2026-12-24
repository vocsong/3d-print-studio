//! Plates that are being sliced or have just been, in the sidebar. Slicing goes on whichever page is
//! open.

use crate::{
    Go,
    engine::{Engine, RECENT_JOBS},
    text::duration,
    theme,
};
use eframe::egui::Ui;
use std::collections::HashSet;
use studio_core::{Error, Job, JobId, JobState, ProjectId};
use studio_slicer::{SLICE, SliceRequest, slice_request, slice_result};

#[derive(Default)]
pub struct Slices {
    dismissed: HashSet<JobId>,
    /// Read again when something changes.
    jobs: Vec<(Job, SliceRequest)>,
    changes: u64,
    problem: Option<String>,
}

/// The project and the plate whose slicing card is open.
pub type Here<'a> = Option<(ProjectId, &'a str)>;

fn load(engine: &Engine) -> Result<Vec<(Job, SliceRequest)>, Error> {
    let mut jobs = Vec::new();
    for job in engine.store.recent_jobs(RECENT_JOBS)? {
        if job.kind == SLICE && engine.is_news(job.id) {
            let request = slice_request(&job)?;
            jobs.push((job, request));
        }
    }
    Ok(jobs)
}

impl Slices {
    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine, here: Here<'_>) -> Option<Go> {
        let changes = engine.changes();
        if self.changes != changes {
            self.changes = changes;
            match load(engine) {
                Ok(jobs) => (self.jobs, self.problem) = (jobs, None),
                Err(error) => self.problem = Some(error.to_string()),
            }
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        let mut go = None;
        for (job, request) in &self.jobs {
            let ended = !matches!(job.state, JobState::Queued | JobState::Running);
            // The card shows the same, and more.
            let seen = here == Some((ProjectId(request.project), &request.plate[..]));
            if seen && ended {
                self.dismissed.insert(job.id);
            }
            if seen || self.dismissed.contains(&job.id) {
                continue;
            }
            let mut done = false;
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                go = show_job(ui, engine, job, request, &mut done).or(go.take());
            });
            if done {
                self.dismissed.insert(job.id);
            }
        }
        go
    }
}

/// Sets `done` once the user has seen it.
fn show_job(
    ui: &mut Ui,
    engine: &Engine,
    job: &Job,
    request: &SliceRequest,
    done: &mut bool,
) -> Option<Go> {
    let name = &request.name;
    match job.state {
        JobState::Queued => drop(ui.label(format!("{name} is waiting to be sliced."))),
        JobState::Running => {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(format!("Slicing {name}…"));
            });
        }
        JobState::Completed => {
            let time = slice_result(job).map(|slice| duration(slice.summary.seconds));
            let time = time.map_or_else(|_| String::new(), |time| format!(" It takes {time}."));
            ui.label(format!("{name} is sliced.{time}"));
        }
        JobState::Failed | JobState::Cancelled => {
            let reason = job.error.as_deref().unwrap_or("It was cancelled.");
            ui.colored_label(theme::ERROR, format!("{name} wasn't sliced. {reason}"));
        }
    }
    let mut go = None;
    ui.horizontal_wrapped(|ui| match job.state {
        JobState::Queued | JobState::Running if job.cancel_requested => {
            ui.weak("Cancelling…");
        }
        JobState::Queued | JobState::Running => {
            if ui.button("Cancel").clicked() {
                engine.cancel(job.id);
            }
        }
        JobState::Completed | JobState::Failed | JobState::Cancelled => {
            if ui.button("Show it").clicked() {
                go = Some(Go::Slicing(
                    ProjectId(request.project),
                    request.plate.clone(),
                ));
                *done = true;
            }
            *done |= ui.button("Dismiss").clicked();
        }
    });
    go
}
