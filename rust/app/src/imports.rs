//! Bringing in model files: choosing one, and showing how it's going. Every page has this.

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, RECENT_JOBS, Ticket, Working},
    theme::{self, main_button},
};
use eframe::egui::{Id, Modal, Ui};
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
};
use studio_core::{Error, Job, JobId, JobState, ProjectId};
use studio_import::{Format, IMPORT, ImportRequest, Place, import_request};
use studio_mesh::Unit;
use studio_ops::PROJECT_ENDING;
use studio_scene::{Origin, listed};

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
    /// One question at a time.
    asking: VecDeque<Asking>,
    /// A file that was opened from outside. Its project opens by itself, unless the user goes
    /// somewhere else first.
    following: Option<Following>,
    /// Read again when something changes.
    jobs: Vec<(Job, ImportRequest)>,
    projects: Vec<Coming>,
    /// How many of those there were.
    came: usize,
    changes: u64,
    problem: Option<String>,
}

/// An STL file doesn't say which unit it uses.
struct Asking {
    files: Vec<PathBuf>,
    unit: Unit,
    into: Option<Place>,
    origin: Option<Origin>,
    follow: bool,
}

/// A whole project from another computer. That isn't a job, because Studio doesn't keep the file.
struct Coming {
    number: usize,
    name: String,
    state: State,
}

enum Following {
    Import(Ticket),
    /// The number of one that's [`Coming`].
    Project(usize),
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
        if let Some(file) = choose_file(Choose::Model) {
            self.take(engine, file, into, origin, false);
        }
    }

    /// Starts importing a file that was opened from outside. Then its project opens by itself, if
    /// it's the only one.
    pub fn open(&mut self, engine: &Engine, file: PathBuf) {
        let alone = !self.is_following();
        self.stop_following();
        self.take(engine, file, None, None, alone);
    }

    fn is_following(&self) -> bool {
        self.following.is_some() || self.asking.iter().any(|asking| asking.follow)
    }

    /// The user is somewhere else by now, so nothing opens by itself any more.
    pub fn stop_following(&mut self) {
        self.following = None;
        for asking in &mut self.asking {
            asking.follow = false;
        }
    }

    /// Starts importing this file, as a new project unless it goes `into` one.
    pub fn take(
        &mut self,
        engine: &Engine,
        file: PathBuf,
        into: Option<Place>,
        origin: Option<Origin>,
        follow: bool,
    ) {
        let name = name_of(&file);
        let ending = file.extension().unwrap_or_default();
        if ending.eq_ignore_ascii_case(PROJECT_ENDING) {
            self.came += 1;
            let number = self.came;
            self.projects.push(Coming {
                number,
                name,
                state: State::Reading(engine.open_project(file)),
            });
            if follow {
                self.following = Some(Following::Project(number));
            }
        } else if Format::of(&name) == Some(Format::Stl) {
            // Files that come together get one question.
            if let Some(last) = self.asking.back_mut()
                && (&last.into, &last.origin) == (&into, &origin)
            {
                last.files.push(file);
                last.follow = false;
                return;
            }
            self.asking.push_back(Asking {
                files: vec![file],
                unit: Unit::Millimetre,
                into,
                origin,
                follow,
            });
        } else {
            let ticket = engine.import(file, Unit::Millimetre, into, origin);
            if follow {
                self.following = Some(Following::Import(ticket));
            }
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
    /// goes in the sidebar, because these come and go and would push a page around. Unless it's
    /// `free`, the page that's open stays.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        here: Option<ProjectId>,
        free: bool,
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
        self.receive();
        let mut go = self.follow(free);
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

    /// Opens what was opened from outside, once it's there.
    fn follow(&mut self, free: bool) -> Option<Go> {
        let found = match self.following.as_ref()? {
            Following::Import(ticket) => {
                let (job, _) = self
                    .jobs
                    .iter()
                    .find(|(job, _)| Some(&job.id) == ticket.get())?;
                if job.is_unfinished() {
                    return None;
                }
                let found = made(job).filter(|_| free);
                if found.is_some() {
                    self.dismissed.insert(job.id);
                }
                found
            }
            Following::Project(number) => {
                let place = self.projects.iter().position(|one| one.number == *number);
                match place.map(|at| (at, &self.projects[at].state)) {
                    Some((_, State::Reading(_))) => return None,
                    Some((at, State::Here(id))) if free => {
                        let id = *id;
                        self.projects.remove(at);
                        Some(id)
                    }
                    _ => None,
                }
            }
        };
        self.following = None;
        found.map(Go::Project)
    }

    fn ask(&mut self, ui: &mut Ui, engine: &Engine) {
        let Some(asking) = self.asking.front_mut() else {
            return;
        };
        let modal = Modal::new(Id::unique("import unit")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            let names: Vec<_> = asking.files.iter().map(|file| name_of(file)).collect();
            ui.strong(match names.len() {
                1 => "Which unit does this file use?".to_owned(),
                several => format!("Which unit do these {several} files use?"),
            });
            ui.label(listed(&names));
            ui.weak("STL files don't say. Most 3D printing models use millimetres.");
            for (choice, name) in UNITS {
                ui.radio_value(&mut asking.unit, choice, name);
            }
            ui.horizontal(|ui| {
                let import = main_button(ui, "Import").clicked();
                let mut ticket = None;
                if import {
                    for file in &asking.files {
                        let (into, origin) = (asking.into.clone(), asking.origin.clone());
                        ticket = Some(engine.import(file.clone(), asking.unit, into, origin));
                    }
                }
                let close = import | ui.button("Close").clicked();
                (close, ticket.filter(|_| asking.follow))
            })
            .inner
        });
        let (close, ticket) = &shown.inner;
        if *close || shown.should_close() {
            if let Some(ticket) = ticket {
                self.following = Some(Following::Import(ticket.clone()));
            }
            self.asking.pop_front();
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
            if let Some(id) = made(job)
                && ui.button("Open it").clicked()
            {
                go = Some(Go::Project(id));
                *done = true;
            }
            *done |= ui.button("Dismiss").clicked();
        }
    });
    go
}

fn name_of(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// The project that an import made or was added to.
fn made(job: &Job) -> Option<ProjectId> {
    let result = job.result.as_ref()?;
    result["project"].as_i64().map(ProjectId)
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
