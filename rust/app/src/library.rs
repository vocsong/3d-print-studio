//! Every project, and the way in for new models.

mod bin;
mod pictures;

use crate::{
    ChooseFile, Go,
    engine::Engine,
    imports::Imports,
    text::{ago, file_size},
    theme::{self, chip, field, main_button},
};
use bin::Bin;
pub use bin::put_back;
use eframe::egui::{
    self, ComboBox, CursorIcon, Id, Image, Modal, Rect, RichText, ScrollArea, Sense, TextureHandle,
    Ui, vec2,
};
use pictures::Pictures;
use serde_json::json;
use studio_core::{
    Asset, AssetId, Details, Error, Filter, Labels, MAX_COLLECTION, MAX_TITLE, Project, ProjectId,
    Shelf,
};
use studio_providers::Link;
use studio_scene::{Origin, Scene};

const PAGE: usize = 48;
const CARD_WIDTH: f32 = 250.0;
const CARD_HEIGHT: f32 = 262.0;
const PICTURE_HEIGHT: f32 = 112.0;

#[derive(Default)]
pub struct LibraryPage {
    filter: Filter,
    /// How many projects to show, in whole pages.
    pages: usize,
    loaded: Option<Loaded>,
    problem: Option<String>,
    dialog: Option<Dialog>,
    /// Shown in place of the library.
    bin: Option<Bin>,
    /// What just went there, so that it can come back at once.
    binned: Option<(ProjectId, String)>,
    /// The user wants to type in the search box.
    searching: bool,
    pictures: Pictures,
}

/// What the screen shows, read again when something changes.
struct Loaded {
    changes: u64,
    filter: Filter,
    pages: usize,
    shelf: Shelf,
    labels: Labels,
    /// How many projects are in the bin.
    bin: usize,
}

enum Dialog {
    NewProject {
        title: String,
        problem: Option<String>,
    },
    Details(Box<DetailsForm>),
}

struct DetailsForm {
    project: Project,
    title: String,
    collection: String,
    tags: String,
    /// The files it's made from, and where each comes from.
    originals: Vec<(Asset, Option<Origin>)>,
    problem: Option<String>,
}

impl DetailsForm {
    fn open(engine: &Engine, id: ProjectId) -> Result<Self, Error> {
        let project = engine.store.project(id)?;
        let scene = engine.store.revision(id, project.current_revision)?.scene;
        let scene: Scene<i64> = serde_json::from_value(scene)?;
        let mut originals = Vec::new();
        for import in scene.imports {
            if let Some(file) = import.file {
                originals.push((engine.store.asset(AssetId(file))?, import.origin));
            }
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
        imports: &mut Imports,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        if let Some(bin) = &mut self.bin {
            if bin.show(ui, engine) {
                self.bin = None;
            }
            return None;
        }
        self.load(engine);
        ui.horizontal(|ui| {
            ui.heading("Model library");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if main_button(ui, "Import model").clicked() {
                    imports.choose(engine, choose_file, None, None);
                }
                if ui.button("New project").clicked() {
                    self.ask_for_new();
                }
                let bin = self.loaded.as_ref().map_or(0, |loaded| loaded.bin);
                if bin > 0 && ui.button(format!("Bin ({bin})")).clicked() {
                    (self.bin, self.binned) = (Some(Bin::default()), None);
                }
            });
        });
        ui.weak("Your original files, working models and every change to them.");
        ui.add_space(6.0);
        self.show_filters(ui);
        ui.add_space(6.0);
        theme::sometimes(ui, |ui| {
            show_problem(ui, self.problem.as_deref());
            self.show_binned(ui, engine);
        });
        let opened = self.show_projects(ui, engine);
        self.show_dialog(ui, engine).or(opened)
    }

    /// Goes from the bin to the projects, if it's open.
    pub fn close_bin(&mut self) {
        self.bin = None;
    }

    /// Asks for the name of a new project.
    pub fn ask_for_new(&mut self) {
        self.dialog = Some(Dialog::NewProject {
            title: String::new(),
            problem: None,
        });
    }

    /// Lets the user type what they're looking for.
    pub fn focus_search(&mut self) {
        self.searching = true;
    }

    fn show_binned(&mut self, ui: &mut Ui, engine: &Engine) {
        let Some((id, title)) = &self.binned else {
            return;
        };
        let mut back = false;
        ui.horizontal(|ui| {
            ui.label(format!("{title} is in the bin."));
            back = ui.button("Put it back").clicked();
        });
        if back {
            let done = put_back(engine, *id);
            self.problem = done.err().map(|error| error.to_string());
            self.binned = None;
        }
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
            Ok(Loaded {
                changes,
                filter: self.filter.clone(),
                pages: self.pages,
                shelf: engine.store.library(&self.filter, self.pages * PAGE)?,
                labels: engine.store.labels()?,
                bin: engine.store.bin()?.len(),
            })
        };
        match read() {
            Ok(loaded) => {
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

    fn show_filters(&mut self, ui: &mut Ui) {
        let before = self.filter.clone();
        let labels = self.loaded.as_ref().map(|loaded| loaded.labels.clone());
        let labels = labels.unwrap_or_default();
        ui.columns_const(|[search, collection, tag]| {
            let words = field(search, "Search", &mut self.filter.text, 200);
            if std::mem::take(&mut self.searching) {
                words.request_focus();
            }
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
        self.pictures.receive(ui.ctx());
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
                            let picture = self.pictures.get(engine, project);
                            show_card(ui, project, picture, &mut go, &mut details);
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
        let modal = Modal::new(Id::unique("library dialog")).frame(theme::dialog());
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
                Dialog::Details(form) => match show_details(ui, engine, form) {
                    None => {}
                    Some(Done::Closed) => close = true,
                    Some(Done::Binned) => {
                        self.binned = Some((form.project.id, form.project.title.clone()));
                        close = true;
                    }
                },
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

fn show_card(
    ui: &mut Ui,
    project: &Project,
    picture: Option<&TextureHandle>,
    go: &mut Option<Go>,
    details: &mut Option<ProjectId>,
) {
    let size = vec2(ui.available_width(), PICTURE_HEIGHT);
    let (place, pointed) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().rect_filled(place, 7.0, theme::BASE);
    if let Some(picture) = picture {
        let whole = Image::new(picture).fit_to_exact_size(place.size());
        let shown = whole.calc_size(place.size(), Some(picture.resolution_vec2()));
        whole.paint_at(ui, Rect::from_center_size(place.center(), shown));
    }
    if pointed.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        *go = Some(Go::Project(project.id));
    }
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
        let across = egui::Layout::left_to_right(egui::Align::Center);
        let size = egui::vec2(ui.available_width(), 32.0);
        ui.allocate_ui_with_layout(size, across, |ui| {
            // Screen readers need to know which project each button is for.
            if theme::named_button(ui, "Open", &format!("Open {}", project.title)) {
                *go = Some(Go::Project(project.id));
            }
            if theme::named_button(ui, "Details", &format!("Details of {}", project.title)) {
                *details = Some(project.id);
            }
        });
    });
}

/// Where a file comes from, as the user or a website put it.
fn show_origin(ui: &mut Ui, origin: &Origin) {
    let title = origin.title.as_deref().unwrap_or("A model");
    let creator = origin.creator.as_deref();
    let by = creator.map_or(String::new(), |creator| format!(" by {creator}"));
    let licence = origin.licence.as_deref().unwrap_or("not noted");
    let text = format!("{title}{by}, from {}. Licence: {licence}", origin.site);
    ui.add(egui::Label::new(RichText::new(text).weak().small()).wrap());
    let evidence = origin.evidence.as_deref();
    // The same link twice says nothing new.
    if let Some(evidence) = evidence.filter(|evidence| origin.page.as_deref() != Some(evidence)) {
        let text = RichText::new(format!("About the licence: {evidence}"));
        ui.add(egui::Label::new(text.weak().small()).wrap());
    }
    // Such a note can come from anywhere, and only a page on the web is safe to open.
    if let Some(page) = origin
        .page
        .as_ref()
        .filter(|page| Link::read(page).is_some())
    {
        let text = RichText::new("Open its page").small().color(theme::ACCENT);
        ui.hyperlink_to(text, page);
    }
}

/// How the user is done with a project's details.
enum Done {
    Closed,
    Binned,
}

fn show_details(ui: &mut Ui, engine: &Engine, form: &mut DetailsForm) -> Option<Done> {
    ui.strong("Project details");
    field(ui, "Project name", &mut form.title, MAX_TITLE);
    field(ui, "Collection name", &mut form.collection, MAX_COLLECTION);
    field(ui, "Tags, separated by commas", &mut form.tags, 2000);
    if !form.originals.is_empty() {
        ui.small("Original files");
        let files = ScrollArea::vertical().max_height(260.0);
        files.show(ui, |ui| {
            for (file, origin) in &form.originals {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(&file.filename).truncate());
                    ui.weak(file_size(file.size));
                });
                if let Some(origin) = origin {
                    show_origin(ui, origin);
                }
            }
        });
    }
    show_problem(ui, form.problem.as_deref());
    let mut result = None;
    ui.horizontal(|ui| {
        if main_button(ui, "Save").clicked() {
            match form.save(engine) {
                Ok(()) => result = Some(Done::Closed),
                Err(Error::Stale { .. }) => {
                    let text = "These details changed while you were editing. Close this and open them again.";
                    form.problem = Some(text.to_owned());
                }
                Err(error) => form.problem = Some(error.to_string()),
            }
        }
        if ui.button("Close").clicked() {
            result = Some(Done::Closed);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Put it in the bin").clicked() {
                let id = form.project.id;
                match engine.step(|changes| changes.put_in_bin(id)) {
                    Ok(()) => result = Some(Done::Binned),
                    Err(error) => form.problem = Some(error.to_string()),
                }
            }
        });
    });
    result
}
