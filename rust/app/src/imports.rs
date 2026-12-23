//! Bringing in model files: choosing one, and showing how it's going. Every page has this.

use crate::{
    ChooseFile, Go,
    engine::{Engine, RECENT_JOBS},
    theme::{self, main_button},
};
use eframe::egui::{Id, Modal, Ui};
use std::{collections::HashSet, path::PathBuf};
use studio_core::{Error, Job, JobId, JobState, ProjectId};
use studio_import::{Format, IMPORT, ImportRequest, Place, import_request};
use studio_mesh::Unit;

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
    changes: u64,
    problem: Option<String>,
}

/// An STL file doesn't say which unit it uses.
struct Asking {
    file: PathBuf,
    unit: Unit,
    into: Option<Place>,
}

impl Imports {
    /// Lets the user pick a file, and starts importing it.
    pub fn choose(&mut self, engine: &Engine, choose_file: &mut ChooseFile, into: Option<Place>) {
        let Some(file) = choose_file() else {
            return;
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if Format::of(&name) == Some(Format::Stl) {
            self.asking = Some(Asking {
                file,
                unit: Unit::Millimetre,
                into,
            });
        } else {
            engine.import(file, Unit::Millimetre, into);
        }
    }

    /// Shows imports that are waiting, running or have just ended. `here` is the open project.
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
        for (job, request) in &self.jobs {
            // What was added to the open project can be seen right there.
            let seen = here.is_some_and(|here| request.into_project() == Some(here));
            if job.state == JobState::Completed && seen {
                self.dismissed.insert(job.id);
            }
            if self.dismissed.contains(&job.id) {
                continue;
            }
            let name = &request.file_name;
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let mut done = false;
                    match job.state {
                        JobState::Queued | JobState::Running => {
                            if job.state == JobState::Running {
                                ui.spinner();
                                ui.label(format!("Reading {name}…"));
                            } else {
                                ui.label(format!("{name} is waiting its turn."));
                            }
                            if job.cancel_requested {
                                ui.weak("Cancelling…");
                            } else if ui.button("Cancel").clicked() {
                                engine.cancel(job.id);
                            }
                        }
                        JobState::Completed => {
                            let id = job.result.as_ref().and_then(|r| r["project"].as_i64());
                            ui.label(match request.into {
                                None => format!("{name} is in your library."),
                                Some(_) => format!("{name} was added to its project."),
                            });
                            if let Some(id) = id
                                && ui.button("Open it").clicked()
                            {
                                go = Some(Go::Project(ProjectId(id)));
                                done = true;
                            }
                            done |= ui.button("Dismiss").clicked();
                        }
                        JobState::Failed | JobState::Cancelled => {
                            let reason = job.error.as_deref();
                            let reason = reason.unwrap_or("The import was cancelled.");
                            let text = format!("{name} wasn't imported. {reason}");
                            ui.colored_label(theme::ERROR, text);
                            done = ui.button("Dismiss").clicked();
                        }
                    }
                    if done {
                        self.dismissed.insert(job.id);
                    }
                });
            });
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
                    engine.import(asking.file.clone(), asking.unit, asking.into.clone());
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
