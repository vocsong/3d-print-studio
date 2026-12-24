//! One project: its plates in 3D, and everything that can be done to what's on them.

mod boxes;
mod checks;
mod commands;
mod facts;
mod filaments;
mod form;
mod measure;
mod slice;
mod tool;
mod versions;

pub(crate) use boxes::number;
pub use commands::Do;
pub use filaments::label as filament_label;

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, Working},
    exports::Exports,
    imports::Imports,
    library::put_back,
    shapes::Shapes,
    text::plural,
    theme::{self, chip, field, main_button},
    view::{Colours, Drag, Item, Layer, Pointed, Skin, View},
};
use checks::Checks;
use eframe::{
    egui::{Align, Id, Layout, Modal, RichText, ScrollArea, TextStyle, Ui, vec2},
    egui_wgpu::RenderState,
};
use filaments::Wish;
use form::Form;
use measure::Measure;
use slice::Slicing;
use std::{collections::BTreeSet, mem, sync::Arc};
use studio_core::{AssetId, Error, Project, ProjectId, Steps, Version};
use studio_edit::{Edit, File, Preview, Saved};
use studio_export::Export;
use studio_import::Place;
use studio_mesh::Mesh;
use studio_scene::{Object, Plate, Scene, listed};
use tool::{Context, Start, Tool};

const SIDE: f32 = 292.0;
/// How many versions the list shows.
const VERSIONS: u32 = 300;
/// The usual space around arranged objects, in millimetres.
const GAP: f64 = 6.0;
const MARGIN: f64 = 8.0;
pub const BED: f64 = 256.0;

pub struct ProjectPage {
    pub id: ProjectId,
    changes: u64,
    loaded: Option<Result<Loaded, String>>,
    /// The id of the plate that's shown.
    plate: String,
    /// Object ids, in the order they were picked.
    selected: Vec<u32>,
    /// `None` if this computer can't draw in 3D.
    view: Option<View>,
    /// Everything that was read so far.
    shapes: Shapes,
    loading: Option<Working<Shapes>>,
    shown: Option<Shown>,
    /// Shown in the view, but not saved.
    draft: Option<Edit>,
    /// The open tool. Nothing else changes the project while there is one.
    tool: Option<Tool>,
    /// What to open next.
    start: Option<Start>,
    /// What the user found in the search.
    todo: Option<Do>,
    /// The user just closed a tool although that lost work.
    gave_up: bool,
    /// What the checks found, while that's open.
    checks: Option<Checks>,
    /// Open instead of the checks.
    measure: Option<Measure>,
    /// The same goes for this one.
    slicing: Option<Slicing>,
    /// A sliced file that the user wants to keep, and what to call it.
    save_sliced: Option<(AssetId, String)>,
    /// Something to do with a finished slice.
    next: Option<Go>,
    problem: Option<String>,
    /// What the user may not have expected from the last change.
    note: Option<String>,
    form: Form,
    dialog: Option<Dialog>,
}

struct Loaded {
    project: Project,
    scene: Scene<i64>,
    steps: Steps,
    versions: Vec<Version>,
    /// See [`commands::has_more`]. That looks at every painted triangle, so not for each frame.
    more: bool,
}

/// What the view shows, so it only changes when this does.
#[derive(PartialEq)]
struct Shown {
    revision: i64,
    plate: String,
    draft: Option<Edit>,
    preview: Option<Same>,
    layer: Layer,
}

/// Two of these are equal only if they're one and the same.
struct Same(Arc<Preview>);

impl PartialEq for Same {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// What can be open above the list of parts.
enum Card {
    Checks(Checks),
    Measure(Measure),
    Slicing(Slicing),
}

/// What the user wants to do with files.
pub enum Files {
    Import,
    Export(Export),
    /// The whole project, for another computer.
    Save,
}

pub enum Dialog {
    Versions,
    Filaments(filaments::Rows),
    RenamePlate { name: String },
}

/// What the user wants done.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// Show it, but don't save it yet.
    Draft(Edit),
    DropDraft,
    Do(Edit),
    Undo,
    Redo,
    Restore(i64),
}

impl ProjectPage {
    pub fn new(id: ProjectId, graphics: Option<RenderState>) -> Self {
        Self {
            id,
            changes: 0,
            loaded: None,
            plate: String::new(),
            selected: Vec::new(),
            view: graphics.map(View::new),
            shapes: Shapes::default(),
            loading: None,
            shown: None,
            draft: None,
            tool: None,
            start: None,
            todo: None,
            gave_up: false,
            checks: None,
            measure: None,
            slicing: None,
            save_sliced: None,
            next: None,
            problem: None,
            note: None,
            form: Form::default(),
            dialog: None,
        }
    }

    /// Does this as soon as it can.
    pub fn do_next(&mut self, what: Do) {
        self.todo = Some(what);
    }

    /// Which plate's slicing card is open.
    pub fn slicing(&self) -> Option<(ProjectId, &str)> {
        let slicing = self.slicing.as_ref().filter(|_| self.tool.is_none())?;
        Some((self.id, &slicing.plate))
    }

    pub fn show_slicing(&mut self, plate: &str) {
        self.plate = plate.to_owned();
        self.selected.clear();
        self.open_card(Card::Slicing(Slicing::new(plate)));
    }

    /// There's only room for one of them.
    fn open_card(&mut self, card: Card) {
        (self.checks, self.measure, self.slicing) = (None, None, None);
        match card {
            Card::Checks(checks) => self.checks = Some(checks),
            Card::Measure(measure) => self.measure = Some(measure),
            Card::Slicing(slicing) => self.slicing = Some(slicing),
        }
    }

    /// Whether this page can close without losing work. If not, it asks the user about that.
    pub fn may_leave(&mut self) -> bool {
        // Without a project to show there's no tool on the page, so no question either.
        let readable = matches!(self.loaded, Some(Ok(_)));
        !readable || self.tool.as_mut().is_none_or(Tool::may_leave)
    }

    /// Whether something is open on this page that the user is in the middle of.
    pub fn is_busy(&self) -> bool {
        self.tool.is_some() || self.dialog.is_some()
    }

    /// Where files go that are dropped on this page, and what that place is called.
    pub fn takes_files(&self) -> Option<(Place, String)> {
        let Some(Ok(loaded)) = self.loaded.as_ref().filter(|_| !self.is_busy()) else {
            return None;
        };
        let place = Place {
            project: self.id.0,
            plate: self.plate.clone(),
        };
        let plates = &loaded.scene.plates;
        let at = plates.iter().position(|plate| plate.id == self.plate)?;
        Some((place, plate_name(&plates[at], at)))
    }

    /// Whether closing it would lose work.
    pub fn has_unsaved(&self) -> bool {
        self.tool.as_ref().is_some_and(Tool::has_unsaved)
    }

    /// Whether the user just said that work may be lost. `None` while the page is asking.
    pub fn answered(&mut self) -> Option<bool> {
        let asking = self.tool.as_ref().is_some_and(Tool::is_asking);
        (!asking).then(|| mem::take(&mut self.gave_up))
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        imports: &mut Imports,
        exports: &mut Exports,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        // First, so the shapes it saved don't have to be read again.
        if let Some(saved) = self.tool.as_mut().and_then(Tool::receive) {
            self.finish(saved);
        }
        self.load(engine);
        self.receive();
        self.update_view();
        // The key that closes a tool does nothing else.
        let tool_open = self.tool.is_some();
        let mut go = None;
        let mut act = None;
        match self.loaded.take() {
            Some(Ok(loaded)) => {
                self.close_other_cards();
                let mut todo = self.show_header(ui, &loaded, &mut go);
                if loaded.project.binned_at.is_some() {
                    self.show_binned(ui, engine);
                }
                self.show_problem(ui);
                todo = self.show_plates(ui, &loaded).or(todo);
                act = self.show_body(ui, engine, &loaded).or(act);
                act = self.show_dialog(ui, &loaded).or(act);
                self.loaded = Some(Ok(loaded));
                if act.is_none() && !tool_open {
                    todo = self.shortcuts(ui).or(todo);
                }
                if let Some(todo) = self.todo.take().or(todo) {
                    let files = &mut (&mut *imports, &mut *exports, &mut *choose_file);
                    act = self.run(engine, todo, files).or(act);
                    ui.ctx().request_repaint();
                }
            }
            Some(Err(problem)) => {
                if ui.button("Back to library").clicked() {
                    go = Some(Go::Library);
                }
                ui.colored_label(theme::ERROR, &problem);
                self.loaded = Some(Err(problem));
            }
            None => {}
        }
        // A draft is only for while something is held. However it ended, it isn't left behind.
        if act.is_none() && self.draft.is_some() && !ui.input(|input| input.pointer.any_down()) {
            act = Some(Act::DropDraft);
        }
        if let Some(act) = act {
            self.perform(engine, act);
            ui.ctx().request_repaint();
        }
        if let Some((file, name)) = self.save_sliced.take() {
            exports.choose_sliced(engine, choose_file, file, &name);
        }
        if let Some(start) = self.start.take() {
            self.open(start, choose_file);
            ui.ctx().request_repaint();
        }
        go.or(self.next.take())
    }

    /// Does everything but what changes the project, and gives that back.
    fn run(
        &mut self,
        engine: &Engine,
        what: Do,
        (imports, exports, choose_file): &mut (&mut Imports, &mut Exports, &mut ChooseFile),
    ) -> Option<Act> {
        let Some(Ok(loaded)) = self.loaded.take() else {
            return None;
        };
        let (act, files) = self.begin(engine, &loaded, what);
        match files {
            None => {}
            Some(Files::Import) => {
                let place = Place {
                    project: self.id.0,
                    plate: self.plate.clone(),
                };
                imports.choose(engine, choose_file, Some(place), None);
            }
            Some(Files::Export(what)) => {
                let name = self.export_name(&loaded, &what);
                exports.choose(engine, choose_file, &loaded.scene, what, &name);
            }
            Some(Files::Save) => exports.choose_project(engine, choose_file, &loaded.project),
        }
        self.loaded = Some(Ok(loaded));
        act
    }

    fn open(&mut self, start: Start, choose_file: &mut ChooseFile) {
        let Some(Ok(loaded)) = &self.loaded else {
            return;
        };
        self.problem = None;
        let form = match start {
            Start::Tool(form) => form,
            Start::Picture { onto } => {
                let Some(path) = choose_file(Choose::Picture) else {
                    return;
                };
                let mut objects = loaded.scene.objects.iter();
                let onto = onto.and_then(|id| objects.find(|object| object.id == id));
                match tool::open_picture(&path, onto) {
                    Ok(form) => form,
                    Err(problem) => {
                        self.problem = Some(problem);
                        return;
                    }
                }
            }
        };
        self.draft = None;
        self.tool = Some(Tool::new(form));
    }

    /// Closes the tool and picks what it made.
    fn finish(&mut self, saved: Saved) {
        if let Some(preview) = self.tool.take().as_ref().and_then(Tool::preview) {
            self.selected = preview.changed().to_vec();
        }
        self.shapes.add_saved(&saved);
        self.form.forget();
        // The new version is there already, even if the window hasn't been told yet.
        self.changes = 0;
    }

    /// Reads the project again if anything was saved.
    fn load(&mut self, engine: &Engine) {
        let changes = engine.changes();
        if self.loaded.is_some() && self.changes == changes {
            return;
        }
        self.changes = changes;
        let new = load(engine, self.id).map_err(|error| error.to_string());
        if let Ok(Loaded { scene, .. }) = &new {
            if scene.plates.iter().all(|plate| plate.id != self.plate) {
                self.plate.clone_from(&scene.plates[0].id);
            }
            self.shapes.tidy(scene);
            let missing = self.shapes.missing(scene);
            self.loading = (!missing.is_empty()).then(|| engine.load_shapes(missing));
            let gone = |id: &u32| scene.objects.iter().all(|object| object.id != *id);
            if self
                .tool
                .as_ref()
                .is_some_and(|tool| tool.objects().iter().any(gone))
            {
                self.tool = None;
            }
        }
        self.loaded = Some(new);
        self.keep_selection();
    }

    /// Lets go of objects that aren't on this plate any more.
    fn keep_selection(&mut self) {
        if let Some(Ok(Loaded { scene, .. })) = &self.loaded {
            let plate = find_plate(scene, &self.plate);
            self.selected.retain(|id| plate.objects.contains(id));
        }
    }

    fn receive(&mut self) {
        match self.loading.as_ref().and_then(Working::answer) {
            None => {}
            Some(Ok(shapes)) => {
                self.shapes.add(shapes);
                self.loading = None;
            }
            Some(Err(problem)) => {
                self.problem = Some(problem);
                self.loading = None;
            }
        }
    }

    /// Shows the plate, with the draft or what a tool would make of it if there is one.
    fn update_view(&mut self) {
        let (Some(Ok(loaded)), Some(view), None) = (&self.loaded, &mut self.view, &self.loading)
        else {
            return;
        };
        let preview = self.tool.as_ref().and_then(Tool::preview);
        let wanted = Shown {
            revision: loaded.project.current_revision,
            plate: self.plate.clone(),
            draft: self.draft.clone(),
            preview: preview.cloned().map(Same),
            layer: self.tool.as_ref().map(Tool::layer).unwrap_or_default(),
        };
        if self.shown.as_ref() == Some(&wanted) {
            return;
        }
        let shapes = &self.shapes;
        let mesh = |file: &i64| shapes.meshes.get(file).cloned();
        let changed = match &self.draft {
            None => None,
            Some(edit) => match studio_edit::apply(&loaded.scene, edit, &mesh) {
                Ok(scene) => {
                    self.problem = None;
                    Some(scene)
                }
                Err(error) => {
                    self.problem = Some(error.to_string());
                    None
                }
            },
        };
        let same_plate = self.shown.as_ref().map(|shown| &shown.plate) == Some(&self.plate);
        let skin = |object: &Object<i64>| {
            let texture = object.texture.as_ref()?;
            let places = shapes.places(texture.corners);
            shapes.skin(texture, texture.image, places, object.report.triangles)
        };
        let (plate, layer) = (&self.plate, wanted.layer);
        if let Some(preview) = preview {
            let made = |file: &File| match file {
                File::Saved(file) => mesh(file),
                File::New(name) => preview.meshes.get(name).cloned(),
            };
            let made_skin = |object: &Object<File>| {
                let texture = object.texture.as_ref()?;
                let File::Saved(image) = texture.image else {
                    return None;
                };
                let places = match &texture.corners {
                    File::Saved(file) => shapes.places(*file),
                    File::New(name) => preview.file(name).cloned(),
                };
                shapes.skin(texture, image, places, object.report.triangles)
            };
            let now = items(&preview.scene, plate, layer, made, made_skin);
            view.show_items(now, !same_plate);
            view.pick_from(items(&loaded.scene, plate, layer, mesh, skin));
        } else {
            let scene = changed.as_ref().unwrap_or(&loaded.scene);
            view.show_items(items(scene, plate, layer, mesh, skin), !same_plate);
        }
        self.shown = Some(wanted);
    }

    fn perform(&mut self, engine: &Engine, act: Act) {
        let Some(Ok(loaded)) = &self.loaded else {
            return;
        };
        let (id, now) = (self.id, loaded.project.current_revision);
        (self.problem, self.note) = (None, None);
        let jump = is_jump(loaded, &act);
        let result = match act {
            Act::Draft(edit) => {
                self.draft = Some(edit);
                return;
            }
            Act::DropDraft => {
                self.draft = None;
                return;
            }
            Act::Do(edit) => {
                let mesh = |file: &i64| self.shapes.meshes.get(file).cloned();
                match studio_edit::apply(&loaded.scene, &edit, &mesh) {
                    Ok(scene) => {
                        let saved = engine.save_edit(id, now, &edit, &scene);
                        if saved.is_ok() {
                            self.follow(&edit, &scene);
                        }
                        saved
                    }
                    Err(error) => Err(Error::Job(error.to_string())),
                }
            }
            Act::Undo => engine.step(|changes| changes.undo(id, now)),
            Act::Redo => engine.step(|changes| changes.redo(id, now)),
            Act::Restore(version) => engine.step(|changes| changes.restore(id, now, version)),
        };
        if jump && result.is_ok() {
            self.selected.clear();
        }
        self.draft = None;
        if let Err(error) = result {
            self.problem = Some(error.to_string());
        }
        // Whatever was typed is either saved now or didn't work.
        self.form.forget();
    }

    /// Looks at what an edit made.
    fn follow(&mut self, edit: &Edit, scene: &Scene<i64>) {
        let Some(Ok(loaded)) = &self.loaded else {
            return;
        };
        match edit {
            Edit::Duplicate { .. } => {
                let old: BTreeSet<_> = loaded.scene.objects.iter().map(|o| o.id).collect();
                let ids = scene.objects.iter().map(|object| object.id);
                self.selected = ids.filter(|id| !old.contains(id)).collect();
            }
            Edit::AddPlate => {
                if let Some(plate) = scene.plates.last() {
                    self.plate.clone_from(&plate.id);
                }
                self.selected.clear();
            }
            Edit::Pack { plate: Some(_), .. } => {
                let old: Vec<_> = loaded.scene.plates.iter().map(|plate| &plate.id).collect();
                let plates = scene.plates.iter().enumerate();
                let new = plates.filter(|(_, plate)| !old.contains(&&plate.id));
                let names: Vec<_> = new.map(|(at, plate)| plate_name(plate, at)).collect();
                if !names.is_empty() {
                    self.note = Some(format!("What didn't fit is on {}.", listed(&names)));
                }
            }
            Edit::Pack { plate: None, .. } => {
                let used = scene
                    .plates
                    .iter()
                    .filter(|plate| !plate.objects.is_empty());
                let used = plural(used.count(), "plate");
                self.note = Some(format!("Everything is on {used} now."));
            }
            _ => {}
        }
    }

    /// It can still be opened, from the history for example.
    fn show_binned(&mut self, ui: &mut Ui, engine: &Engine) {
        ui.horizontal(|ui| {
            ui.colored_label(theme::WARNING, "This project is in the bin.");
            if ui.button("Put it back").clicked() {
                let done = put_back(engine, self.id);
                self.problem = done.err().map(|error| error.to_string());
            }
        });
    }

    fn show_header(&self, ui: &mut Ui, loaded: &Loaded, go: &mut Option<Go>) -> Option<Do> {
        let mut todo = None;
        ui.horizontal(|ui| {
            if ui.button("Back to library").clicked() {
                *go = Some(Go::Library);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.tool.is_some() {
                    ui.disable();
                }
                if main_button(ui, "Import here").clicked() {
                    todo = Some(Do::Files(Files::Import));
                }
                if let Some(start) = tool::show_add(ui) {
                    todo = Some(Do::Start(start));
                }
                if theme::named_button(ui, "Ask", "Ask for a change") {
                    let ask = tool::Ask::new(self.selected.clone());
                    todo = Some(Do::Start(Start::tool(ask)));
                }
                let plate = find_plate(&loaded.scene, &self.plate);
                if let Some(files) = tool::show_export(ui, &loaded.scene, plate, &self.selected) {
                    todo = Some(Do::Files(files));
                }
                if ui.button("Versions").clicked() {
                    todo = Some(Do::Show(Dialog::Versions));
                }
                let step = |ui: &mut Ui, name: &str, to: Option<i64>| {
                    ui.add_enabled(to.is_some(), eframe::egui::Button::new(name))
                        .clicked()
                };
                if step(ui, "Redo", loaded.steps.redo) {
                    todo = Some(Do::Act(Act::Redo));
                }
                if step(ui, "Undo", loaded.steps.undo) {
                    todo = Some(Do::Act(Act::Undo));
                }
            });
        });
        let project = &loaded.project;
        ui.horizontal_wrapped(|ui| {
            ui.heading(&project.title);
            ui.weak(format!("Version {}", project.current_revision));
            if let Some(collection) = &project.collection {
                ui.weak(collection);
            }
            for tag in &project.tags {
                chip(ui, tag);
            }
        });
        todo
    }

    /// What to call the file, before the user has a say.
    fn export_name(&self, loaded: &Loaded, what: &Export) -> String {
        let (scene, title) = (&loaded.scene, &loaded.project.title);
        match what {
            Export::ThreeMf { plate: Some(id) } if scene.plates.len() > 1 => {
                let mut plates = scene.plates.iter().enumerate();
                let plate = plates.find(|(_, plate)| plate.id == *id);
                let plate = plate.map(|(position, plate)| plate_name(plate, position));
                format!("{title} - {}", plate.unwrap_or_default())
            }
            Export::Stl { objects } | Export::Step { objects } | Export::Glb { objects } => {
                let one = scene
                    .objects
                    .iter()
                    .find(|object| [object.id] == objects[..]);
                one.map_or(title, |object| &object.name).clone()
            }
            Export::ThreeMf { .. } => title.clone(),
        }
    }

    fn show_problem(&mut self, ui: &mut Ui) {
        theme::sometimes(ui, |ui| {
            for (said, colour) in [
                (&mut self.problem, theme::ERROR),
                (&mut self.note, theme::TEXT),
            ] {
                let Some(text) = said else { continue };
                let mut done = false;
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(colour, &*text);
                    done = ui.button("Dismiss").clicked();
                });
                if done {
                    *said = None;
                }
            }
        });
    }

    fn show_plates(&self, ui: &mut Ui, loaded: &Loaded) -> Option<Do> {
        let scene = &loaded.scene;
        let mut todo = None;
        ui.horizontal_wrapped(|ui| {
            if self.tool.is_some() {
                ui.disable();
            }
            for (position, plate) in scene.plates.iter().enumerate() {
                let name = plate_name(plate, position);
                let here = plate.id == self.plate;
                if ui.selectable_label(here, name).clicked() && !here {
                    todo = Some(Do::Plate(plate.id.clone()));
                }
            }
            let plate = find_plate(scene, &self.plate);
            if ui.button("Add plate").clicked() {
                todo = Some(Do::Act(Act::Do(Edit::AddPlate)));
            }
            if ui.button("Rename plate").clicked() {
                let name = plate.name.clone().unwrap_or_default();
                todo = Some(Do::Show(Dialog::RenamePlate { name }));
            }
            if plate.objects.is_empty() {
                if scene.plates.len() > 1 && ui.button("Remove plate").clicked() {
                    let plate = plate.id.clone();
                    todo = Some(Do::Act(Act::Do(Edit::RemovePlate { plate })));
                }
                return;
            }
            let about = "Puts everything close together, turned where that helps. What doesn't fit goes \
                         on a new plate.";
            if ui.button("Arrange").on_hover_text(about).clicked() {
                todo = Some(Do::Act(Act::Do(self.arrange(false))));
            }
            let about = "Shares everything out again, with one filament on each plate, because that's \
                         what can be sliced.";
            if loaded.more && ui.button("Arrange all").on_hover_text(about).clicked() {
                todo = Some(Do::Act(Act::Do(self.arrange(true))));
            }
            if ui.button("Check").clicked() {
                todo = Some(Do::Check);
            }
            if self.view.is_some() && ui.button("Measure").clicked() {
                todo = Some(Do::Measure);
            }
            if ui.button("Slice").clicked() {
                todo = Some(Do::Slice);
            }
        });
        todo
    }

    /// Goes to another plate. What's open is about the old one.
    fn show_plate(&mut self, id: String) {
        self.plate = id;
        self.selected.clear();
        self.draft = None;
        self.close_other_cards();
    }

    /// Closes the cards that are about another plate than the one that's shown.
    fn close_other_cards(&mut self) {
        let plate = &self.plate;
        self.checks = self.checks.take().filter(|open| open.plate == *plate);
        self.measure = self.measure.take().filter(|open| open.plate == *plate);
        self.slicing = self.slicing.take().filter(|open| open.plate == *plate);
    }

    fn show_body(&mut self, ui: &mut Ui, engine: &Engine, loaded: &Loaded) -> Option<Act> {
        let scene = &loaded.scene;
        let plate = find_plate(scene, &self.plate);
        let height = ui.available_height();
        let gap = ui.spacing().item_spacing.x;
        let mut act = None;
        ui.horizontal_top(|ui| {
            let middle = (ui.available_width() - SIDE - gap).max(200.0);
            let downward = Layout::top_down(Align::Min);
            ui.allocate_ui_with_layout(vec2(middle, height), downward, |ui| {
                act = self.show_view(ui, engine, loaded, plate);
            });
            ui.allocate_ui_with_layout(vec2(SIDE, height), downward, |ui| {
                if self.show_tool(ui, engine, loaded) {
                    return;
                }
                // It stays in sight while the parts it's about are being changed.
                self.show_checks(ui, engine, loaded);
                let revision = loaded.project.current_revision;
                let mut measure = self.measure.take();
                if measure.as_mut().is_some_and(|open| open.show(ui, revision)) {
                    self.measure = measure;
                }
                self.show_slice_card(ui, engine, loaded);
                let side = ScrollArea::vertical().auto_shrink(false);
                side.show(ui, |ui| {
                    facts::show_list(ui, scene, plate, &mut self.selected);
                    match filaments::show_card(ui, scene, &self.selected) {
                        None => {}
                        Some(Wish::Do(edit)) => act = Some(Act::Do(edit)),
                        Some(Wish::Open(start)) => self.start = Some(start),
                        Some(Wish::Change(rows)) => self.dialog = Some(Dialog::Filaments(rows)),
                    }
                    if !self.selected.is_empty() {
                        let start = tool::show_change(ui, scene, &self.selected);
                        self.start = start.or(self.start.take());
                        let revision = loaded.project.current_revision;
                        let changed = self.form.show(ui, scene, revision, &self.selected);
                        act = changed.or(act.take());
                    }
                    if let [id] = self.selected[..] {
                        let edit = facts::show_object(ui, scene, id);
                        act = edit.map(Act::Do).or(act.take());
                    }
                    scene.imports.iter().for_each(|i| facts::show_import(ui, i));
                });
            });
        });
        act
    }

    fn show_slice_card(&mut self, ui: &mut Ui, engine: &Engine, loaded: &Loaded) {
        let Some(mut slicing) = self.slicing.take() else {
            return;
        };
        let busy = self.loading.is_some();
        match slicing.show(ui, engine, loaded, busy) {
            None => self.slicing = Some(slicing),
            Some(slice::Wish::Close) => {}
            Some(slice::Wish::Check(settings)) => {
                let revision = loaded.project.current_revision;
                let checks = Checks::start(engine, &loaded.scene, revision, &self.plate, settings);
                self.open_card(Card::Checks(checks));
            }
            Some(slice::Wish::Save(file)) => {
                self.save_sliced = Some((file, slicing.file_name(loaded)));
                self.slicing = Some(slicing);
            }
            Some(slice::Wish::Layers(job)) => {
                self.next = Some(Go::Layers(job));
                self.slicing = Some(slicing);
            }
            Some(slice::Wish::Print(job)) => {
                self.next = Some(Go::Print(job, None));
                self.slicing = Some(slicing);
            }
            Some(slice::Wish::Printed(job)) => {
                self.next = Some(Go::Printed(Some(job), None));
                self.slicing = Some(slicing);
            }
        }
    }

    fn show_checks(&mut self, ui: &mut Ui, engine: &Engine, loaded: &Loaded) {
        let Some(mut checks) = self.checks.take() else {
            return;
        };
        let revision = loaded.project.current_revision;
        let look = checks.show(ui, engine, &loaded.scene, revision, &self.shapes);
        let Some(look) = look else {
            return;
        };
        self.checks = Some(checks);
        if let Some(look) = look {
            self.selected = look.parts;
            if let Some(view) = &mut self.view {
                view.look_at(&look.place);
            }
            ui.ctx().request_repaint();
        }
    }

    /// Shows the open tool. Returns false if there's none.
    fn show_tool(&mut self, ui: &mut Ui, engine: &Engine, loaded: &Loaded) -> bool {
        let Some(mut tool) = self.tool.take() else {
            return false;
        };
        if tool.show(ui, &self.context(engine, loaded)) {
            self.gave_up = tool.is_asking();
        } else {
            self.tool = Some(tool);
        }
        true
    }

    fn context<'a>(&'a self, engine: &'a Engine, loaded: &'a Loaded) -> Context<'a> {
        Context {
            engine,
            project: self.id,
            revision: loaded.project.current_revision,
            scene: &loaded.scene,
            plate: &self.plate,
            shapes: &self.shapes,
        }
    }

    fn show_view(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        loaded: &Loaded,
        plate: &Plate,
    ) -> Option<Act> {
        let scene = &loaded.scene;
        let mut tool = self.tool.take();
        let marks = tool
            .as_ref()
            .map(|t| t.marks(&self.context(engine, loaded)));
        let found = self.checks.as_ref().map(|checks| checks.marks().to_vec());
        let measured = self.measure.as_ref().map(Measure::marks);
        let marks = marks.or(found).or(measured).unwrap_or_default();
        let Some(view) = &mut self.view else {
            self.tool = tool;
            theme::panel().show(ui, |ui| {
                ui.label(
                    "This computer can't show models in 3D. You can still pick objects from the \
                     list.",
                );
            });
            return None;
        };
        let mut act = None;
        ui.horizontal_wrapped(|ui| {
            view.show_tools(ui);
            ui.separator();
            ui.add_enabled_ui(tool.is_none(), |ui| {
                act = form::show_actions(ui, scene, &self.selected);
            });
            if self.loading.is_some() {
                ui.spinner();
                ui.label("Reading the shapes…");
            } else if plate.objects.is_empty() && tool.is_none() {
                ui.label("Nothing on this plate yet");
            }
        });
        let hint = ui.text_style_height(&TextStyle::Small) + 10.0;
        let size = vec2(ui.available_width(), ui.available_height() - hint);
        let drag = match &tool {
            Some(tool) if tool.paints() => Drag::Paint,
            None if self.measure.is_some() && self.loading.is_none() => Drag::Point,
            None if self.loading.is_none() => Drag::Move,
            _ => Drag::Turn,
        };
        let preview = tool.as_ref().and_then(Tool::preview);
        let bright = match (&tool, preview) {
            (Some(tool), _) if tool.about_colours() => &[],
            (_, Some(preview)) => preview.changed(),
            (None, None) if self.measure.is_some() => &[],
            (_, None) => &self.selected[..],
        };
        let pointed = view.show(ui, size, bright, drag, &marks);
        let hint = match &tool {
            None if self.measure.is_some() => {
                "Click two places. Near a corner or an edge, it takes that. Drag to turn."
            }
            None => "Click a part to pick it, then drag it to move it. Drag anywhere else to turn.",
            Some(tool) => tool.click_hint().unwrap_or("Drag to turn."),
        };
        let hint = format!("{hint} Hold Shift to slide. Scroll to zoom.");
        ui.small(RichText::new(hint).weak());
        if let Some(open) = &mut tool {
            if let Some(pointed) = pointed
                && open.point(pointed, &self.context(engine, loaded))
            {
                ui.ctx().request_repaint();
            }
            self.tool = tool;
            return None;
        }

        if let Some(mut measure) = self.measure.take() {
            let hit = match &pointed {
                Some(Pointed::Over(hit) | Pointed::Clicked { hit, .. }) => *hit,
                _ => None,
            };
            let pixel = hit.map_or(0.0, |hit| view.pixel(hit.distance));
            let context = self.context(engine, loaded);
            let changed = match (pointed, hit) {
                (Some(Pointed::Over(_)), hit) => measure.hover(hit, pixel, &context),
                (Some(Pointed::Clicked { .. }), Some(hit)) => {
                    measure.click(hit, pixel, &context);
                    true
                }
                _ => false,
            };
            if changed {
                ui.ctx().request_repaint();
            }
            self.measure = Some(measure);
            return act;
        }

        let slide = |[x, y]: [f64; 2]| Edit::Move {
            objects: self.selected.clone(),
            by: [x, y, 0.0],
        };
        match pointed {
            None | Some(Pointed::Painting(_) | Pointed::Painted | Pointed::Over(_)) => act,
            Some(Pointed::Dragging(by)) => Some(Act::Draft(slide(by))),
            Some(Pointed::Dropped(by)) => Some(Act::Do(slide(by))),
            Some(Pointed::LetGo) => Some(Act::DropDraft),
            Some(Pointed::Clicked { hit, add }) => {
                // While new shapes are being read, the view still shows the old ones.
                let hit = hit.map(|hit| hit.object);
                let hit = hit.filter(|id| plate.objects.contains(id));
                let picked = hit.map_or_else(Vec::new, |id| together(scene, plate, id));
                if !add {
                    self.selected = picked;
                } else if picked.iter().all(|id| self.selected.contains(id)) {
                    self.selected.retain(|id| !picked.contains(id));
                } else {
                    let new = picked.into_iter().filter(|id| !self.selected.contains(id));
                    let new: Vec<_> = new.collect();
                    self.selected.extend(new);
                }
                None
            }
        }
    }

    fn show_dialog(&mut self, ui: &mut Ui, loaded: &Loaded) -> Option<Act> {
        let mut dialog = self.dialog.take()?;
        let (mut act, mut close) = (None, false);
        let modal = Modal::new(Id::unique("project dialog")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| match &mut dialog {
            Dialog::Versions => {
                ui.set_width(520.0);
                let now = loaded.project.current_revision;
                match versions::show(ui, &loaded.versions, now) {
                    None => {}
                    Some(versions::Wish::GoBack(version)) => act = Some(Act::Restore(version)),
                    Some(versions::Wish::Compare(version)) => {
                        self.next = Some(Go::Compare(self.id, [version, now]));
                    }
                }
                let done = act.is_some() || self.next.is_some();
                close = ui.button("Close").clicked() || done;
            }
            Dialog::Filaments(rows) => {
                // It doesn't change any shapes, so it doesn't need them.
                let try_it = |edit: &Edit| studio_edit::apply(&loaded.scene, edit, &|_| None);
                let (edit, done) = filaments::show_dialog(ui, rows, &try_it);
                (act, close) = (edit.map(Act::Do), done);
            }
            Dialog::RenamePlate { name } => {
                ui.set_width(400.0);
                field(ui, "Plate name", name, 100);
                ui.horizontal(|ui| {
                    if main_button(ui, "Rename").clicked() {
                        act = Some(Act::Do(Edit::RenamePlate {
                            plate: self.plate.clone(),
                            name: name.clone(),
                        }));
                    }
                    close = ui.button("Close").clicked() || act.is_some();
                });
            }
        });
        if !close && !shown.should_close() {
            self.dialog = Some(dialog);
        }
        act
    }
}

/// Whether this goes to a version that isn't right next to the current one. Object numbers can
/// mean something else there, so nothing should stay picked.
fn is_jump(loaded: &Loaded, act: &Act) -> bool {
    let operation = |number: i64| {
        let version = loaded.versions.iter().find(|v| v.number == number);
        version.map(|version| &version.operation)
    };
    let is_restore =
        |number: i64| operation(number).is_none_or(|operation| operation["operation"] == "restore");
    match act {
        Act::Restore(_) => true,
        Act::Undo => {
            let now = loaded.project.current_revision;
            // After an undo or a redo, the change that would be undone is an earlier one.
            let repeated = operation(now).and_then(|operation| {
                let kind = operation["operation"].as_str();
                let repeats = matches!(kind, Some("undo" | "redo"));
                operation["revision"].as_i64().filter(|_| repeats)
            });
            is_restore(repeated.unwrap_or(now))
        }
        Act::Redo => loaded.steps.redo.is_none_or(is_restore),
        Act::Draft(_) | Act::DropDraft | Act::Do(_) => false,
    }
}

fn load(engine: &Engine, id: ProjectId) -> Result<Loaded, Error> {
    let project = engine.store.project(id)?;
    let scene = engine.store.revision(id, project.current_revision)?.scene;
    let scene: Scene<i64> = serde_json::from_value(scene)?;
    // Only its own fixed wording, so it's safe to show and save.
    scene
        .check()
        .map_err(|error| Error::Job(error.to_string()))?;
    Ok(Loaded {
        steps: engine.store.steps(id)?,
        versions: engine.store.versions(id, VERSIONS)?,
        more: commands::has_more(&scene),
        project,
        scene,
    })
}

/// What's on this plate, ready to draw.
fn items<F>(
    scene: &Scene<F>,
    plate: &str,
    layer: Layer,
    mesh: impl Fn(&F) -> Option<Arc<Mesh>>,
    skin: impl Fn(&Object<F>) -> Option<Skin>,
) -> Vec<Item> {
    let objects = on_plate(scene, find_plate(scene, plate));
    let item = |object: &Object<F>| {
        Some(Item {
            id: object.id,
            mesh: mesh(&object.mesh)?,
            transform: object.transform,
            bounds: object.bounds,
            colours: Colours::new(object, scene, layer),
            skin: skin(object).filter(|_| layer == Layer::Filaments),
        })
    };
    objects.filter_map(item).collect()
}

/// The same for shapes that were read, the way it's going to look.
pub fn items_of(scene: &Scene<i64>, plate: &str, shapes: &Shapes) -> Vec<Item> {
    let mesh = |file: &i64| shapes.meshes.get(file).cloned();
    let skin = |object: &Object<i64>| {
        let texture = object.texture.as_ref()?;
        let places = shapes.places(texture.corners);
        shapes.skin(texture, texture.image, places, object.report.triangles)
    };
    items(scene, plate, Layer::Filaments, mesh, skin)
}

fn find_plate<'a, F>(scene: &'a Scene<F>, id: &str) -> &'a Plate {
    let mut plates = scene.plates.iter();
    plates
        .find(|plate| plate.id == id)
        .unwrap_or(&scene.plates[0])
}

fn on_plate<'a, F>(scene: &'a Scene<F>, plate: &'a Plate) -> impl Iterator<Item = &'a Object<F>> {
    let ids = plate.objects.iter();
    ids.filter_map(|id| scene.objects.iter().find(|object| object.id == *id))
}

/// The object and the rest of its group on this plate.
fn together<F>(scene: &Scene<F>, plate: &Plate, id: u32) -> Vec<u32> {
    let group = on_plate(scene, plate).find(|object| object.id == id);
    match group.and_then(|object| object.group) {
        None => vec![id],
        Some(group) => on_plate(scene, plate)
            .filter(|object| object.group == Some(group))
            .map(|object| object.id)
            .collect(),
    }
}

pub fn plate_name(plate: &Plate, position: usize) -> String {
    match &plate.name {
        Some(name) => name.clone(),
        None => format!("Plate {}", position + 1),
    }
}

fn short(name: &str, limit: usize) -> String {
    let mut text: String = name.chars().take(limit).collect();
    if text.len() < name.len() {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool with a lot of work in it.
    struct Work;

    impl tool::Form for Work {
        fn title(&self) -> &str {
            "Work"
        }

        fn objects(&self) -> &[u32] {
            &[]
        }

        fn show(&mut self, _: &mut Ui, _: &Context<'_>) {}

        fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
            Ok(Edit::AddPlate)
        }

        fn losing(&self) -> Option<String> {
            Some("A lot.".to_owned())
        }
    }

    /// The page only shows the problem then, so nobody could answer a question about the tool.
    #[test]
    fn a_project_that_cannot_be_read_can_be_left() {
        let mut page = ProjectPage::new(ProjectId(1), None);
        page.tool = Some(Tool::new(Box::new(Work)));
        page.loaded = Some(Err("It's damaged.".to_owned()));
        assert!(page.may_leave() && page.answered() == Some(false));
    }
}
