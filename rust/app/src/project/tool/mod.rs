//! Tools that change shapes. A tool shows what it would do, and saves it only when asked to.

mod ask;
mod blocks;
mod brush;
mod colours;
mod cuts;
mod mend;
mod menu;
mod part;

pub use ask::Ask;
pub use blocks::open_picture;
pub use brush::{Brush, next_filament};
pub use colours::{FromPicture, Match};
pub use menu::{
    Item, Start, THIS_PLATE, adds, change_part, changes, exports, show_add, show_change,
    show_export,
};
pub use part::Part;

use crate::{
    engine::{Engine, Working},
    shapes::Shapes,
    text::count,
    theme::{self, main_button},
    view::{Dab, Hit, Layer, Mark, Pointed},
};
use eframe::egui::{Grid, Key, RichText, ScrollArea, Ui};
use std::{sync::Arc, time::Duration};
use studio_core::ProjectId;
use studio_edit::{Edit, Preview, Saved};
use studio_mesh::Bounds;
use studio_scene::{Object, Scene};

/// How long a value stays the same before it's tried out, in seconds. Without this, every letter
/// that's typed would start the helper again.
const PAUSE: f64 = 0.15;

/// What a tool works on.
pub struct Context<'a> {
    pub engine: &'a Engine,
    pub project: ProjectId,
    pub revision: i64,
    pub scene: &'a Scene<i64>,
    /// The id of the plate that's shown.
    pub plate: &'a str,
    pub shapes: &'a Shapes,
}

impl Context<'_> {
    pub fn object(&self, id: u32) -> Option<&Object<i64>> {
        self.scene.objects.iter().find(|object| object.id == id)
    }
}

/// The part that's different for each tool.
pub trait Form {
    fn title(&self) -> &str;

    /// The objects it changes. Without them it closes.
    fn objects(&self) -> &[u32];

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>);

    /// What to do, or what's still missing.
    fn edit(&self, context: &Context<'_>) -> Result<Edit, String>;

    /// What clicking a surface does, for tools that use it.
    fn click_hint(&self) -> Option<&'static str> {
        None
    }

    fn click(&mut self, _: &Hit, _: &Context<'_>) {}

    /// Whether dragging across a part paints it.
    fn paints(&self) -> bool {
        false
    }

    /// The brush went over these.
    fn brush(&mut self, _: &[Dab], _: &Context<'_>) {}

    /// The brush was lifted.
    fn lift(&mut self) {}

    /// The brush is above this, or nothing. Returns true if that changes anything.
    fn hover(&mut self, _: Option<Hit>) -> bool {
        false
    }

    /// Escape was pressed. Returns true if that was about something in the form, so the tool
    /// stays open.
    fn escape(&mut self) -> bool {
        false
    }

    /// What would be gone if the tool closed now, if that's more than a few clicks of work.
    fn losing(&self) -> Option<String> {
        None
    }

    /// Which paint the view should show.
    fn layer(&self) -> Layer {
        Layer::Filaments
    }

    /// Whether it's about colours. Then nothing in the view should be tinted.
    fn about_colours(&self) -> bool {
        self.paints()
    }

    fn marks(&self, _: &Context<'_>) -> Vec<Mark> {
        Vec::new()
    }
}

/// An edit, and the version it's for.
type Attempt = (i64, Edit);

pub struct Tool {
    form: Box<dyn Form>,
    /// What the form says now, and when it began to say so.
    asked: Option<Attempt>,
    since: f64,
    /// What `trying`, `preview` or `problem` is about.
    tried: Option<Attempt>,
    trying: Option<Working<Preview>>,
    preview: Option<Arc<Preview>>,
    problem: Option<String>,
    missing: Option<String>,
    /// Save it as soon as it's ready.
    apply: bool,
    saving: Option<Working<Saved>>,
    /// Whether the keyboard was busy the last time this was drawn.
    typing: bool,
    /// The user wants to close it, but was told first what that would lose.
    leaving: bool,
}

impl Tool {
    pub fn new(form: Box<dyn Form>) -> Self {
        Self {
            form,
            asked: None,
            since: f64::NEG_INFINITY,
            tried: None,
            trying: None,
            preview: None,
            problem: None,
            missing: None,
            apply: false,
            saving: None,
            typing: false,
            leaving: false,
        }
    }

    pub fn objects(&self) -> &[u32] {
        self.form.objects()
    }

    /// What the view should show, once there's something.
    pub fn preview(&self) -> Option<&Arc<Preview>> {
        self.preview.as_ref()
    }

    pub fn click_hint(&self) -> Option<&'static str> {
        self.form.click_hint()
    }

    pub fn click(&mut self, hit: &Hit, context: &Context<'_>) {
        if self.saving.is_none() {
            self.form.click(hit, context);
        }
    }

    pub fn marks(&self, context: &Context<'_>) -> Vec<Mark> {
        self.form.marks(context)
    }

    pub fn paints(&self) -> bool {
        self.form.paints()
    }

    pub fn layer(&self) -> Layer {
        self.form.layer()
    }

    pub fn about_colours(&self) -> bool {
        self.form.about_colours()
    }

    /// What the pointer does while the tool paints.
    /// Returns true if something changed, so it has to be drawn again.
    pub fn point(&mut self, pointed: Pointed, context: &Context<'_>) -> bool {
        match pointed {
            Pointed::Over(hit) => return self.form.hover(hit),
            Pointed::Clicked { hit: Some(hit), .. } => self.click(&hit, context),
            Pointed::Painting(dabs) if self.saving.is_none() => self.form.brush(&dabs, context),
            Pointed::Painted => self.form.lift(),
            _ => {}
        }
        true
    }

    /// Whether it can close without losing work. If not, it asks the user about that.
    pub fn may_leave(&mut self) -> bool {
        // What's being saved is safe, whatever happens to the tool.
        self.leaving = self.has_unsaved();
        !self.leaving
    }

    pub fn has_unsaved(&self) -> bool {
        self.saving.is_none() && self.form.losing().is_some()
    }

    pub fn is_asking(&self) -> bool {
        self.leaving
    }

    /// Picks up what got ready in the background. Gives back what was saved, once it is.
    pub fn receive(&mut self) -> Option<Saved> {
        if let Some(answer) = self.trying.as_ref().and_then(Working::answer) {
            self.trying = None;
            match answer {
                Ok(preview) => self.preview = Some(Arc::new(preview)),
                Err(problem) => self.fail(problem),
            }
        }
        let answer = self.saving.as_ref()?.answer()?;
        self.saving = None;
        match answer {
            Ok(saved) => Some(saved),
            Err(problem) => {
                self.fail(problem);
                None
            }
        }
    }

    fn fail(&mut self, problem: String) {
        self.preview = None;
        self.problem = Some(problem);
        self.apply = false;
    }

    /// Returns true once the user doesn't want it any more.
    pub fn show(&mut self, ui: &mut Ui, context: &Context<'_>) -> bool {
        let mut closed = false;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // However long the form gets, the buttons stay in sight.
            let rows = if self.leaving { 6.0 } else { 3.0 };
            let space = ui.spacing();
            let buttons = rows * space.interact_size.y + (rows - 1.0) * space.item_spacing.y;
            ScrollArea::vertical()
                .max_height(ui.available_height() - buttons)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // Leaves room for the scroll bar.
                    ui.set_max_width(ui.available_width() - 6.0);
                    ui.strong(self.form.title());
                    if let [object] = self.form.objects()
                        && let Some(object) = context.object(*object)
                    {
                        ui.weak(super::short(&object.name, 60));
                    }
                    let form = &mut self.form;
                    ui.add_enabled_ui(self.saving.is_none(), |ui| form.show(ui, context));
                    self.keep_up(ui, context);
                    self.show_outcome(ui, context);
                });
            ui.separator();
            self.show_progress(ui);
            // Enter and Escape are for the box that's being typed in, if there is one. It has let
            // go of the keyboard by now.
            let pressed = |key| !self.typing && ui.input(|input| input.key_pressed(key));
            let (enter, escape) = (pressed(Key::Enter), pressed(Key::Escape));
            let escape = escape && !self.form.escape();
            ui.horizontal(|ui| {
                let same = |preview: &Arc<Preview>| preview.changed().is_empty();
                let ready = self.saving.is_none()
                    && self.missing.is_none()
                    && self.problem.is_none()
                    && !self.preview.as_ref().is_some_and(same);
                let button = ui.add_enabled_ui(ready, |ui| main_button(ui, "Apply"));
                if button.inner.clicked() || ready && enter {
                    self.apply = true;
                    ui.ctx().request_repaint();
                }
                if ui.button("Cancel").clicked() || escape {
                    closed = self.may_leave();
                }
            });
            closed |= self.show_question(ui);
        });
        self.typing = ui.ctx().egui_wants_keyboard_input();
        closed
    }

    /// Asks whether work may be lost, if the user wants to leave. Returns true if it may.
    fn show_question(&mut self, ui: &mut Ui) -> bool {
        let asking = self.leaving && self.saving.is_none();
        let losing = self.form.losing().filter(|_| asking);
        let Some(losing) = losing else {
            self.leaving = false;
            return false;
        };
        ui.colored_label(theme::WARNING, losing);
        ui.horizontal(|ui| {
            if ui.button("Keep working").clicked() {
                self.leaving = false;
            }
            ui.button("Throw it away").clicked()
        })
        .inner
    }

    /// Tries out what the form says now, or saves it if that was asked.
    fn keep_up(&mut self, ui: &Ui, context: &Context<'_>) {
        if self.saving.is_some() {
            return;
        }
        let edit = match self.form.edit(context) {
            Ok(edit) => edit,
            Err(missing) => {
                self.missing = Some(missing);
                (self.asked, self.tried, self.trying) = (None, None, None);
                (self.preview, self.problem, self.apply) = (None, None, false);
                return;
            }
        };
        self.missing = None;
        let asked = (context.revision, edit);
        if self.tried.as_ref() == Some(&asked) {
            if self.apply
                && self.trying.is_none()
                && let Some(preview) = self.preview.clone()
            {
                self.apply = false;
                let (project, revision) = (context.project, context.revision);
                self.saving = Some(context.engine.save_preview(project, revision, preview));
            }
            return;
        }
        let (now, held) = ui.input(|input| (input.time, input.pointer.any_down()));
        if self.asked.as_ref() != Some(&asked) {
            // The first one doesn't have to wait.
            self.since = if self.asked.is_some() {
                now
            } else {
                f64::NEG_INFINITY
            };
            self.asked = Some(asked.clone());
        }
        if !asked.1.needs_helper() {
            self.trying = None;
            let mesh = |file: &i64| context.shapes.meshes.get(file).cloned();
            self.problem = None;
            match Preview::quick(context.scene, asked.1.clone(), &mesh) {
                Ok(preview) => self.preview = Some(Arc::new(preview)),
                Err(error) => self.fail(error.to_string()),
            }
            self.tried = Some(asked);
            // The view was drawn before this.
            ui.ctx().request_repaint();
            return;
        }
        if !self.apply && (held || now - self.since < PAUSE) {
            let again = Duration::from_secs_f64(PAUSE);
            ui.ctx().request_repaint_after(again);
            return;
        }
        // Dropping the old one first stops its helper.
        self.trying = None;
        self.trying = Some(
            context
                .engine
                .preview(context.scene.clone(), asked.1.clone()),
        );
        self.tried = Some(asked);
        self.problem = None;
    }

    fn show_progress(&self, ui: &mut Ui) {
        let busy = match (&self.saving, &self.trying) {
            (Some(_), _) => Some("Saving…"),
            (None, Some(_)) => Some("Trying it out…"),
            (None, None) => None,
        };
        ui.horizontal(|ui| {
            if let Some(busy) = busy {
                ui.spinner();
                ui.label(busy);
            } else if let Some(missing) = &self.missing {
                ui.add(eframe::egui::Label::new(
                    RichText::new(missing).color(theme::WARNING),
                ));
            } else if self.problem.is_some() {
                ui.colored_label(theme::ERROR, "That doesn't work.");
            } else if self.preview.is_some() {
                ui.weak("The view shows how it would be.");
            }
        });
    }

    fn show_outcome(&self, ui: &mut Ui, context: &Context<'_>) {
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        let Some(preview) = &self.preview else {
            return;
        };
        let old = context.scene.objects.iter();
        let old = old.filter(|object| self.form.objects().contains(&object.id));
        let known = |id: u32| context.object(id).is_some();
        let new = preview.scene.objects.iter();
        let new = new.filter(|o| self.form.objects().contains(&o.id) || !known(o.id));
        show_facts(ui, Facts::of(old), Facts::of(new));
        for note in &preview.notes {
            let colour = if note.warning {
                theme::WARNING
            } else {
                theme::TEXT
            };
            ui.colored_label(colour, &note.text);
        }
    }
}

struct Facts {
    parts: usize,
    bounds: Bounds,
    /// `None` if one of them isn't closed.
    volume: Option<f64>,
    triangles: usize,
}

impl Facts {
    fn of<'a, F: 'a>(objects: impl Iterator<Item = &'a Object<F>>) -> Option<Self> {
        let all = objects.map(|object| Self {
            parts: 1,
            bounds: object.bounds,
            volume: object
                .report
                .volume
                .map(|volume| volume * object.transform.volume_factor()),
            triangles: object.report.triangles,
        });
        all.reduce(|a, b| Self {
            parts: a.parts + b.parts,
            bounds: a.bounds.with(&b.bounds),
            volume: a.volume.zip(b.volume).map(|(a, b)| a + b),
            triangles: a.triangles + b.triangles,
        })
    }

    fn rows(&self) -> [(&'static str, String); 6] {
        let [width, depth, height] = self.bounds.size().map(|side| format!("{side:.2} mm"));
        let volume = self.volume.map_or_else(
            || "Not closed".to_owned(),
            |volume| format!("{:.2} cm³", volume / 1000.0),
        );
        [
            ("Parts", count(self.parts)),
            ("Width", width),
            ("Depth", depth),
            ("Height", height),
            ("Volume", volume),
            ("Triangles", count(self.triangles)),
        ]
    }
}

fn show_facts(ui: &mut Ui, before: Option<Facts>, after: Option<Facts>) {
    let Some(after) = after else {
        return;
    };
    let before = before.map(|facts| facts.rows());
    if before.as_ref() == Some(&after.rows()) {
        return;
    }
    let grid = Grid::new("before and after").spacing([12.0, 2.0]);
    grid.min_row_height(18.0).show(ui, |ui| {
        if before.is_some() {
            ui.label("");
            ui.small("Before");
            ui.small("After");
            ui.end_row();
        }
        for (row, (name, value)) in after.rows().into_iter().enumerate() {
            ui.weak(name);
            if let Some(before) = &before {
                ui.weak(&before[row].1);
            }
            ui.label(value);
            ui.end_row();
        }
    });
}
