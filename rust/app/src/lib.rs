//! The desktop window. Product rules belong in crates that don't depend on this one,
//! so they can be reused without a window.

mod engine;
mod exports;
mod imports;
mod library;
mod project;
mod shapes;
mod slices;
mod text;
mod theme;
mod view;

pub use engine::{Engine, Slicer, Wake};

use eframe::egui::{self, CentralPanel, Frame, Margin, Panel, RichText, ScrollArea};
use eframe::{CreationContext, egui_wgpu::RenderState};
use project::ProjectPage;
use std::path::PathBuf;
use studio_core::{Error, ProjectId};

pub const TITLE: &str = "Vocs 3D Studio";

/// A kind of file to ask the user for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choose {
    Model,
    Picture,
    /// Where to save something. `name` is only a suggestion.
    Save {
        name: String,
        ending: &'static str,
    },
}

/// Asks the user for a file. Tests put their own in place of the system's window.
pub type ChooseFile = Box<dyn FnMut(Choose) -> Option<PathBuf>>;

/// What a screen wants the window to do next.
enum Go {
    Library,
    Project(ProjectId),
    /// A plate of a project, with its slicing card open.
    Slicing(ProjectId, String),
}

/// What the user wanted when a page asked whether unsaved work may be lost.
enum Leaving {
    Page(Go),
    Window,
}

pub struct StudioApp {
    /// Or why the library couldn't be opened.
    engine: Result<Engine, String>,
    choose_file: ChooseFile,
    library: library::LibraryPage,
    imports: imports::Imports,
    exports: exports::Exports,
    slices: slices::Slices,
    project: Option<ProjectPage>,
    leaving: Option<Leaving>,
    problems: Vec<String>,
    /// For drawing in 3D. Some computers can't.
    graphics: Option<RenderState>,
}

impl StudioApp {
    pub fn new(
        context: &CreationContext<'_>,
        engine: Result<Engine, Error>,
        choose_file: ChooseFile,
    ) -> Self {
        theme::apply(&context.egui_ctx);
        Self {
            engine: engine.map_err(|error| error.to_string()),
            choose_file,
            library: library::LibraryPage::default(),
            imports: imports::Imports::default(),
            exports: exports::Exports::default(),
            slices: slices::Slices::default(),
            project: None,
            leaving: None,
            problems: Vec::new(),
            graphics: context.wgpu_render_state.clone(),
        }
    }

    /// Whether the open page can close without losing work. If not, it asks the user about that.
    fn may_leave(&mut self) -> bool {
        self.project.as_mut().is_none_or(ProjectPage::may_leave)
    }
}

impl eframe::App for StudioApp {
    /// Unlike `ui`, this also runs while the window is minimized.
    fn logic(&mut self, context: &egui::Context, _: &mut eframe::Frame) {
        let (closing, minimized) = context.input(|input| {
            let window = input.viewport();
            (window.close_requested(), window.minimized == Some(true))
        });
        if !closing || self.may_leave() {
            return;
        }
        self.leaving = Some(Leaving::Window);
        context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if minimized {
            // Nobody would see the question.
            context.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            context.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        context.request_repaint();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let engine = match &self.engine {
            Ok(engine) => engine,
            Err(problem) => {
                CentralPanel::default().show(ui, |ui| {
                    ui.heading("Studio couldn't open your library");
                    ui.colored_label(theme::ERROR, problem);
                    ui.weak("Close this window, sort that out, then open Studio again.");
                });
                return;
            }
        };
        self.problems.extend(engine.take_problems());

        let mut go = None;
        let side = Frame::new()
            .fill(theme::SIDEBAR)
            .inner_margin(Margin::symmetric(14, 20));
        Panel::left("sections")
            .resizable(false)
            .exact_size(168.0)
            .frame(side)
            .show(ui, |ui| {
                ui.label(RichText::new(TITLE).strong().size(17.0));
                ui.add_space(18.0);
                let here = self.project.is_none();
                let wide = egui::Layout::top_down_justified(egui::Align::Min);
                let library = ui
                    .with_layout(wide, |ui| ui.selectable_label(here, "Library"))
                    .inner;
                if library.clicked() {
                    go = Some(Go::Library);
                }
                ui.add_space(12.0);
                let here = self.project.as_ref().map(|project| project.id);
                let slicing = self.project.as_ref().and_then(ProjectPage::slicing);
                let (imports, exports) = (&mut self.imports, &mut self.exports);
                let slices = &mut self.slices;
                let news = ScrollArea::vertical().max_height(ui.available_height() - 70.0);
                let next = news.show(ui, |ui| {
                    exports.show(ui);
                    let slice = slices.show(ui, engine, slicing);
                    imports.show(ui, engine, here).or(slice)
                });
                go = next.inner.or(go.take());
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.small(RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION"))).weak());
                    ui.small(RichText::new("Early build. Printing comes later.").weak());
                });
            });
        let page = Frame::new()
            .fill(theme::BASE)
            .inner_margin(Margin::symmetric(20, 18));
        CentralPanel::default().frame(page).show(ui, |ui| {
            let problems = &mut self.problems;
            theme::sometimes(ui, |ui| {
                problems.retain(|problem| {
                    let mut keep = true;
                    theme::panel().show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(theme::ERROR, problem);
                            keep = !ui.button("Dismiss").clicked();
                        });
                    });
                    keep
                });
            });
            let (imports, choose) = (&mut self.imports, &mut self.choose_file);
            let next = match &mut self.project {
                // Turning the wheel over the 3D view zooms, so this page doesn't scroll.
                Some(project) => project.show(ui, engine, imports, &mut self.exports, choose),
                None => {
                    let library = &mut self.library;
                    let page = ScrollArea::vertical().auto_shrink(false);
                    page.show(ui, |ui| library.show(ui, engine, imports, choose))
                        .inner
                }
            };
            go = next.or(go.take());
        });
        if go.is_some() && !self.may_leave() {
            self.leaving = go.take().map(Leaving::Page);
            ui.ctx().request_repaint();
        }
        match self.project.as_mut().map(ProjectPage::answered) {
            // It's still asking.
            Some(None) => {}
            Some(Some(true)) => match self.leaving.take() {
                Some(Leaving::Page(to)) => go = Some(to),
                Some(Leaving::Window) => {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                None => {}
            },
            Some(Some(false)) | None => self.leaving = None,
        }
        match go {
            Some(Go::Library) => self.project = None,
            Some(Go::Project(id)) => {
                self.project = Some(ProjectPage::new(id, self.graphics.clone()))
            }
            Some(Go::Slicing(id, plate)) => {
                let mut page = match self.project.take().filter(|page| page.id == id) {
                    Some(page) => page,
                    None => ProjectPage::new(id, self.graphics.clone()),
                };
                page.show_slicing(&plate);
                self.project = Some(page);
            }
            None => {}
        }
    }
}
