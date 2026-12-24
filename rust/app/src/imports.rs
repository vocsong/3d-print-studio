//! Bringing in model files: choosing one, and showing how it's going. Every page has this.

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, RECENT_JOBS, Working},
    theme::{self, main_button},
};
use eframe::egui::{Id, Modal, Ui};
use std::{collections::HashSet, path::PathBuf};
use studio_core::{Error, Job, JobId, JobState, ProjectId};
use studio_import::{Format, IMPORT, ImportRequest, Place, import_request};
use studio_mesh::Unit;
use studio_ops::PROJECT_ENDING;
use studio_scene::Origin;

const UNITS: [(Unit, &str); 6] = [
    (Unit::Millimetre, "Millimetres"),
    (Unit::Centimetre, "Centimetres"),
    (Unit::Metre, "Metres"),
    (Unit::Micron, "Microns"),
    (Unit::Inch, "Inches"),
    (Unit::Foot, "Feet"),
];

#[derive(Default)]
pub struct Imports {
    dismissed: HashSet<JobId>,
    asking: Option<Asking>,
    /// Read again when something changes.
    jobs: Vec<(Job, ImportRequest)>,
    projects: Vec<Coming>,
    changes: u64,
    problem: Option<String>,
}

/// An STL file doesn't say which unit it uses.
struct Asking {
    file: PathBuf,
    unit: Unit,
    into: Option<Place>,
    origin: Option<Origin>,
}

/// A whole project from another computer. That isn't a job, because Studio doesn't keep the file.
struct Coming {
    name: String,
    state: State,
}

enum State {
    Reading(Working<ProjectId>),
    Here(ProjectId),
    Failed(String),
}

impl Imports {
    /// Lets the user pick a file, and starts importing it. `origin` is where they got it.
    pub fn choose(
        &mut self,
        engine: &Engine,
        choose_file: &mut ChooseFile,
        into: Option<Place>,
        origin: Option<Origin>,
    ) {
        let Some(file) = choose_file(Choose::Model) else {
            return;
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let ending = file.extension().unwrap_or_default();
        if ending.eq_ignore_ascii_case(PROJECT_ENDING) {
            self.projects.push(Coming {
                name: name.into_owned(),
                state: State::Reading(engine.open_project(file)),
            });
        } else if Format::of(&name) == Some(Format::Stl) {
            self.asking = Some(Asking {
                file,
                unit: Unit::Millimetre,
                into,
                origin,
            });
        } else {
            engine.import(file, Unit::Millimetre, into, origin);
        }
    }

    /// Notices what's done.
    pub fn receive(&mut self) {
        for project in &mut self.projects {
            if let State::Reading(work) = &project.state
                && let Some(answer) = work.answer()
            {
                project.state = answer.map_or_else(State::Failed, State::Here);
            }
        }
    }

    /// Other files are jobs, and those aren't counted here.
    pub fn going_on(&self) -> impl Iterator<Item = String> {
        let reading = self.projects.iter();
        let reading = reading.filter(|one| matches!(one.state, State::Reading(_)));
        reading.map(|one| format!("Reading {}", one.name))
    }

    pub fn failures(&self) -> usize {
        let failed = self.projects.iter();
        failed
            .filter(|one| matches!(one.state, State::Failed(_)))
            .count()
    }

    /// Shows imports that are waiting, running or have just ended. `here` is the open project. This
    /// goes in the sidebar, because these come and go and would push a page around.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        here: Option<ProjectId>,
    ) -> Option<Go> {
        self.ask(ui, engine);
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
        self.receive();
        self.projects.retain_mut(|project| {
            let card = theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                project.show(ui, &mut go)
            });
            card.inner
        });
        for (job, request) in &self.jobs {
            // What was added to the open project can be seen right there.
            let seen = here.is_some_and(|here| request.into_project() == Some(here));
            if job.state == JobState::Completed && seen {
                self.dismissed.insert(job.id);
            }
            if self.dismissed.contains(&job.id) {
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

    fn ask(&mut self, ui: &mut Ui, engine: &Engine) {
        let Some(mut asking) = self.asking.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("import unit")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            ui.strong("Which unit does this file use?");
            ui.weak("STL files don't say. Most 3D printing models use millimetres.");
            for (choice, name) in UNITS {
                ui.radio_value(&mut asking.unit, choice, name);
            }
            ui.horizontal(|ui| {
                let import = main_button(ui, "Import").clicked();
                if import {
                    let (into, origin) = (asking.into.clone(), asking.origin.clone());
                    engine.import(asking.file.clone(), asking.unit, into, origin);
                }
                import | ui.button("Close").clicked()
            })
            .inner
        });
        if !shown.inner && !shown.should_close() {
            self.asking = Some(asking);
        }
    }
}

impl Coming {
    /// Returns false once the user has seen it.
    fn show(&self, ui: &mut Ui, go: &mut Option<Go>) -> bool {
        let name = &self.name;
        match &self.state {
            State::Reading(_) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(format!("Reading {name}…"));
                });
                !ui.button("Cancel").clicked()
            }
            State::Here(id) => {
                ui.label(format!("{name} is in your library."));
                let buttons = ui.horizontal_wrapped(|ui| {
                    let open = ui.button("Open it").clicked();
                    if open {
                        *go = Some(Go::Project(*id));
                    }
                    open | ui.button("Dismiss").clicked()
                });
                !buttons.inner
            }
            State::Failed(reason) => {
                let text = format!("{name} wasn't opened. {reason}");
                ui.colored_label(theme::ERROR, text);
                !ui.button("Dismiss").clicked()
            }
        }
    }
}

/// Sets `done` once the user has seen it.
fn show_job(
    ui: &mut Ui,
    engine: &Engine,
    job: &Job,
    request: &ImportRequest,
    done: &mut bool,
) -> Option<Go> {
    let name = &request.file_name;
    let mut go = None;
    match job.state {
        JobState::Queued => {
            ui.label(format!("{name} is waiting its turn."));
        }
        JobState::Running => {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(format!("Reading {name}…"));
            });
        }
        JobState::Completed => {
            ui.label(match request.into {
                None => format!("{name} is in your library."),
                Some(_) => format!("{name} was added to its project."),
            });
        }
        JobState::Failed | JobState::Cancelled => {
            let reason = job.error.as_deref();
            let reason = reason.unwrap_or("The import was cancelled.");
            let text = format!("{name} wasn't imported. {reason}");
            ui.colored_label(theme::ERROR, text);
        }
    }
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
            let id = job.result.as_ref().and_then(|r| r["project"].as_i64());
            if let Some(id) = id
                && ui.button("Open it").clicked()
            {
                go = Some(Go::Project(ProjectId(id)));
                *done = true;
            }
            *done |= ui.button("Dismiss").clicked();
        }
    });
    go
}

fn load(engine: &Engine) -> Result<Vec<(Job, ImportRequest)>, Error> {
    let mut jobs = Vec::new();
    for job in engine.store.recent_jobs(RECENT_JOBS)? {
        if job.kind == IMPORT && engine.is_news(job.id) {
            let request = import_request(&engine.store, &job)?;
            jobs.push((job, request));
        }
    }
    Ok(jobs)
}
