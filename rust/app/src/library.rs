//! Every project, and the way in for new models.

use crate::{
    ChooseFile, Go,
    engine::Engine,
    text::{ago, file_size},
    theme::{self, chip, field, main_button},
};
use eframe::egui::{self, ComboBox, Id, Modal, RichText, Ui};
use serde_json::json;
use std::{collections::HashSet, path::PathBuf};
use studio_core::{
    Asset, AssetId, Details, Error, Filter, Job, JobId, JobState, Labels, MAX_COLLECTION,
    MAX_TITLE, Project, ProjectId, Shelf,
};
use studio_import::{Format, IMPORT, import_file_name};
use studio_mesh::Unit;
use studio_scene::Scene;

const PAGE: usize = 48;
const CARD_WIDTH: f32 = 250.0;
const CARD_HEIGHT: f32 = 150.0;
/// Enough to notice every import that's waiting or has just ended.
const RECENT_JOBS: u32 = 100;
const UNITS: [(Unit, &str); 6] = [
    (Unit::Millimetre, "Millimetres"),
    (Unit::Centimetre, "Centimetres"),
    (Unit::Metre, "Metres"),
    (Unit::Micron, "Microns"),
    (Unit::Inch, "Inches"),
    (Unit::Foot, "Feet"),
];

#[derive(Default)]
pub struct LibraryPage {
    filter: Filter,
    /// How many projects to show, in whole pages.
    pages: usize,
    loaded: Option<Loaded>,
    problem: Option<String>,
    /// Imports seen waiting or running since the window opened. Older failures aren't news.
    watched: HashSet<JobId>,
    dismissed: HashSet<JobId>,
    dialog: Option<Dialog>,
}

/// What the screen shows, read again when something changes.
struct Loaded {
    changes: u64,
    filter: Filter,
    pages: usize,
    shelf: Shelf,
    labels: Labels,
    imports: Vec<(Job, String)>,
}

enum Dialog {
    NewProject {
        title: String,
        problem: Option<String>,
    },
    /// An STL file doesn't say which unit it uses.
    Unit {
        file: PathBuf,
        unit: Unit,
    },
    Details(Box<DetailsForm>),
}

struct DetailsForm {
    project: Project,
    title: String,
    collection: String,
    tags: String,
    originals: Vec<Asset>,
    problem: Option<String>,
}

impl DetailsForm {
    fn open(engine: &Engine, id: ProjectId) -> Result<Self, Error> {
        let project = engine.store.project(id)?;
        let scene = engine.store.revision(id, project.current_revision)?.scene;
        let scene: Scene<i64> = serde_json::from_value(scene)?;
        let mut originals = Vec::new();
        for file in scene.imports.iter().filter_map(|import| import.file) {
            originals.push(engine.store.asset(AssetId(file))?);
        }
        Ok(Self {
            title: project.title.clone(),
            collection: project.collection.clone().unwrap_or_default(),
            tags: project.tags.join(", "),
            originals,
            problem: None,
            project,
        })
    }

    fn save(&self, engine: &Engine) -> Result<(), Error> {
        let details = Details {
            title: self.title.clone(),
            collection: Some(self.collection.clone()),
            tags: self.tags.split(',').map(str::to_owned).collect(),
        };
        let (id, version) = (self.project.id, self.project.details_version);
        engine
            .store
            .save(|changes| changes.set_details(id, version, &details))?;
        engine.changed();
        Ok(())
    }
}

impl LibraryPage {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        self.load(engine);
        let mut go = None;

        ui.horizontal(|ui| {
            ui.heading("Model library");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if main_button(ui, "Import model").clicked()
                    && let Some(file) = choose_file()
                {
                    self.chosen(engine, file);
                }
                if ui.button("New project").clicked() {
                    self.dialog = Some(Dialog::NewProject {
                        title: String::new(),
                        problem: None,
                    });
                }
            });
        });
        ui.weak("Your original files, working models and every change to them.");
        ui.add_space(6.0);
        self.show_filters(ui);
        ui.add_space(6.0);
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        go = self.show_imports(ui, engine).or(go);
        go = self.show_projects(ui, engine).or(go);
        go = self.show_dialog(ui, engine).or(go);
        go
    }

    fn load(&mut self, engine: &Engine) {
        self.pages = self.pages.max(1);
        let changes = engine.changes();
        if self.loaded.as_ref().is_some_and(|loaded| {
            loaded.changes == changes && loaded.filter == self.filter && loaded.pages == self.pages
        }) {
            return;
        }
        let read = || -> Result<Loaded, Error> {
            let store = &engine.store;
            let mut imports = Vec::new();
            for job in store.recent_jobs(RECENT_JOBS)? {
                if job.kind == IMPORT {
                    let name = import_file_name(store, &job)?;
                    imports.push((job, name));
                }
            }
            Ok(Loaded {
                changes,
                filter: self.filter.clone(),
                pages: self.pages,
                shelf: store.library(&self.filter, self.pages * PAGE)?,
                labels: store.labels()?,
                imports,
            })
        };
        match read() {
            Ok(loaded) => {
                for (job, _) in &loaded.imports {
                    if matches!(job.state, JobState::Queued | JobState::Running) {
                        self.watched.insert(job.id);
                    }
                }
                self.loaded = Some(loaded);
                self.problem = None;
            }
            // Keeps showing what it had, and tries again after the next change.
            Err(error) => {
                self.problem = Some(error.to_string());
                if let Some(loaded) = &mut self.loaded {
                    loaded.changes = changes;
                    loaded.filter = self.filter.clone();
                    loaded.pages = self.pages;
                }
            }
        }
    }

    fn chosen(&mut self, engine: &Engine, file: PathBuf) {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if Format::of(&name) == Some(Format::Stl) {
            self.dialog = Some(Dialog::Unit {
                file,
                unit: Unit::Millimetre,
            });
        } else {
            engine.import(file, Unit::Millimetre);
        }
    }

    fn show_filters(&mut self, ui: &mut Ui) {
        let before = self.filter.clone();
        let labels = self.loaded.as_ref().map(|loaded| loaded.labels.clone());
        let labels = labels.unwrap_or_default();
        ui.columns_const(|[search, collection, tag]| {
            field(search, "Search", &mut self.filter.text, 200);
            choose(
                collection,
                "Collection",
                &labels.collections,
                &mut self.filter.collection,
            );
            choose(tag, "Tag", &labels.tags, &mut self.filter.tag);
        });
        if self.filter != before {
            self.pages = 1;
        }
    }

    fn show_imports(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        let mut go = None;
        let imports = self.loaded.iter().flat_map(|loaded| &loaded.imports);
        for (job, name) in imports {
            if !self.watched.contains(&job.id) || self.dismissed.contains(&job.id) {
                continue;
            }
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| match job.state {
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
                        ui.label(format!("{name} is in your library."));
                        let id = job.result.as_ref().and_then(|r| r["project"].as_i64());
                        if let Some(id) = id
                            && ui.button("Open it").clicked()
                        {
                            self.dismissed.insert(job.id);
                            go = Some(Go::Project(ProjectId(id)));
                        }
                        if ui.button("Dismiss").clicked() {
                            self.dismissed.insert(job.id);
                        }
                    }
                    JobState::Failed | JobState::Cancelled => {
                        let reason = job.error.as_deref().unwrap_or("The import was cancelled.");
                        let text = format!("{name} wasn't imported. {reason}");
                        ui.colored_label(theme::ERROR, text);
                        if ui.button("Dismiss").clicked() {
                            self.dismissed.insert(job.id);
                        }
                    }
                });
            });
        }
        go
    }

    fn show_projects(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        let loaded = self.loaded.as_ref()?;
        if loaded.shelf.projects.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                if self.filter == Filter::default() {
                    ui.strong("Your library is empty.");
                    ui.weak("Import an STL, STEP, 3MF, GLB or glTF file to start.");
                } else {
                    ui.strong("No projects match.");
                    ui.weak("Try another search, collection or tag.");
                }
            });
            return None;
        }
        let (mut go, mut details) = (None, None);
        let gap = ui.spacing().item_spacing.x;
        let columns = ((ui.available_width() + gap) / (CARD_WIDTH + gap)).max(1.0) as usize;
        let width = (ui.available_width() + gap) / columns as f32 - gap;
        for row in loaded.shelf.projects.chunks(columns) {
            ui.horizontal_top(|ui| {
                for project in row {
                    let size = egui::vec2(width, CARD_HEIGHT);
                    let downward = egui::Layout::top_down(egui::Align::Min);
                    ui.allocate_ui_with_layout(size, downward, |ui| {
                        theme::panel().show(ui, |ui| {
                            let inside = size - egui::vec2(30.0, 30.0);
                            ui.set_min_size(inside);
                            ui.set_max_size(inside);
                            show_card(ui, project, &mut go, &mut details);
                        });
                    });
                }
            });
        }
        if loaded.shelf.more && ui.button("Show older projects").clicked() {
            self.pages += 1;
        }
        if let Some(id) = details {
            match DetailsForm::open(engine, id) {
                Ok(form) => self.dialog = Some(Dialog::Details(Box::new(form))),
                Err(error) => self.problem = Some(error.to_string()),
            }
        }
        go
    }

    fn show_dialog(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        let mut dialog = self.dialog.take()?;
        let (mut close, mut go) = (false, None);
        let modal = Modal::new(Id::unique("library dialog"))
            .frame(theme::panel().inner_margin(egui::Margin::same(20)));
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            match &mut dialog {
                Dialog::NewProject { title, problem } => {
                    ui.strong("New project");
                    let name = field(ui, "Project name", title, MAX_TITLE);
                    if problem.is_none() && title.is_empty() {
                        name.request_focus();
                    }
                    show_problem(ui, problem.as_deref());
                    ui.horizontal(|ui| {
                        if main_button(ui, "Create").clicked() {
                            match create(engine, title) {
                                Ok(id) => go = Some(Go::Project(id)),
                                Err(error) => *problem = Some(error.to_string()),
                            }
                        }
                        close = ui.button("Close").clicked();
                    });
                }
                Dialog::Unit { file, unit } => {
                    ui.strong("Which unit does this file use?");
                    ui.weak("STL files don't say. Most 3D printing models use millimetres.");
                    for (choice, name) in UNITS {
                        ui.radio_value(unit, choice, name);
                    }
                    ui.horizontal(|ui| {
                        if main_button(ui, "Import").clicked() {
                            engine.import(file.clone(), *unit);
                            close = true;
                        }
                        close |= ui.button("Close").clicked();
                    });
                }
                Dialog::Details(form) => {
                    let (saved, closed) = show_details(ui, engine, form);
                    close = saved || closed;
                }
            }
        });
        if !close && go.is_none() && !shown.should_close() {
            self.dialog = Some(dialog);
        }
        go
    }
}

fn create(engine: &Engine, title: &str) -> Result<ProjectId, Error> {
    let scene = serde_json::to_value(Scene::<i64>::blank())?;
    let operation = json!({ "operation": "create" });
    let id = engine
        .store
        .save(|changes| changes.create_project(title, &scene, &operation))?;
    engine.changed();
    Ok(id)
}

fn show_problem(ui: &mut Ui, problem: Option<&str>) {
    if let Some(problem) = problem {
        ui.colored_label(theme::ERROR, problem);
    }
}

fn choose(ui: &mut Ui, label: &str, choices: &[String], chosen: &mut Option<String>) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let name = ui.small(label);
        ComboBox::from_id_salt(label)
            .width(ui.available_width())
            .selected_text(chosen.as_deref().unwrap_or("All"))
            .truncate()
            .show_ui(ui, |ui| {
                ui.selectable_value(chosen, None, "All");
                for choice in choices {
                    ui.selectable_value(chosen, Some(choice.clone()), choice);
                }
            })
            .response
            .labelled_by(name.id);
    });
}

fn show_card(ui: &mut Ui, project: &Project, go: &mut Option<Go>, details: &mut Option<ProjectId>) {
    let title = egui::Label::new(RichText::new(&project.title).strong().size(16.0));
    ui.add(title.truncate());
    let collection = project.collection.as_deref().unwrap_or("No collection");
    let changed = ago(&project.updated_at);
    let line = RichText::new(format!("{collection} · Changed {changed}")).weak();
    ui.add(egui::Label::new(line.small()).truncate());
    ui.horizontal(|ui| {
        const SHOWN: usize = 3;
        for tag in project.tags.iter().take(SHOWN) {
            let mut short: String = tag.chars().take(12).collect();
            if short.len() < tag.len() {
                short.push('…');
            }
            chip(ui, &short);
        }
        if project.tags.len() > SHOWN {
            ui.small(format!("+{}", project.tags.len() - SHOWN));
        }
    });
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 32.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                // Screen readers need to know which project each button is for.
                if named_button(ui, "Open", &format!("Open {}", project.title)) {
                    *go = Some(Go::Project(project.id));
                }
                if named_button(ui, "Details", &format!("Details of {}", project.title)) {
                    *details = Some(project.id);
                }
            },
        );
    });
}

fn named_button(ui: &mut Ui, text: &str, name: &str) -> bool {
    let button = ui.button(text);
    let enabled = ui.is_enabled();
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    button.clicked()
}

/// Says if it was saved, and if it was closed.
fn show_details(ui: &mut Ui, engine: &Engine, form: &mut DetailsForm) -> (bool, bool) {
    ui.strong("Project details");
    field(ui, "Project name", &mut form.title, MAX_TITLE);
    field(ui, "Collection name", &mut form.collection, MAX_COLLECTION);
    field(ui, "Tags, separated by commas", &mut form.tags, 2000);
    if !form.originals.is_empty() {
        ui.small("Original files");
        for file in &form.originals {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(&file.filename).truncate());
                ui.weak(file_size(file.size));
            });
        }
    }
    show_problem(ui, form.problem.as_deref());
    let mut result = (false, false);
    ui.horizontal(|ui| {
        if main_button(ui, "Save").clicked() {
            match form.save(engine) {
                Ok(()) => result.0 = true,
                Err(Error::Stale { .. }) => {
                    let text = "These details changed while you were editing. Close this and open them again.";
                    form.problem = Some(text.to_owned());
                }
                Err(error) => form.problem = Some(error.to_string()),
            }
        }
        result.1 = ui.button("Close").clicked();
    });
    result
}
