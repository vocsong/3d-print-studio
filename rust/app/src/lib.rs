//! The desktop window. Product rules belong in crates that don't depend on this one,
//! so they can be reused without a window.

mod engine;
mod exports;
mod imports;
mod library;
mod project;
mod shapes;
mod text;
mod theme;
mod view;

pub use engine::{Engine, Wake};

use eframe::egui::{self, CentralPanel, Frame, Margin, Panel, RichText, ScrollArea};
use eframe::{CreationContext, egui_wgpu::RenderState};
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
}

pub struct StudioApp {
    /// Or why the library couldn't be opened.
    engine: Result<Engine, String>,
    choose_file: ChooseFile,
    library: library::LibraryPage,
    imports: imports::Imports,
    exports: exports::Exports,
    project: Option<project::ProjectPage>,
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
            project: None,
            problems: Vec::new(),
            graphics: context.wgpu_render_state.clone(),
        }
    }
}

impl eframe::App for StudioApp {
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
                let (imports, exports) = (&mut self.imports, &mut self.exports);
                let news = ScrollArea::vertical().max_height(ui.available_height() - 70.0);
                let next = news.show(ui, |ui| {
                    exports.show(ui);
                    imports.show(ui, engine, here)
                });
                go = next.inner.or(go.take());
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.small(RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION"))).weak());
                    ui.small(RichText::new("Early build. Slicing and printing come later.").weak());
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
        let closing = ui.ctx().input(|input| input.viewport().close_requested());
        if (go.is_some() || closing)
            && let Some(project) = &mut self.project
            && !project.may_leave()
        {
            if closing {
                let stay = egui::ViewportCommand::CancelClose;
                ui.ctx().send_viewport_cmd(stay);
            }
            ui.ctx().request_repaint();
            return;
        }
        match go {
            Some(Go::Library) => self.project = None,
            Some(Go::Project(id)) => {
                self.project = Some(project::ProjectPage::new(id, self.graphics.clone()))
            }
            None => {}
        }
    }
}
