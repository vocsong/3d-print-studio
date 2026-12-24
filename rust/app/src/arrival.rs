//! Before a library is open: where it should be, or where it went.

use crate::{
    Choose, ChooseFile,
    text::file_size,
    theme::{self, main_button},
};
use eframe::egui::{Align, CentralPanel, Layout, Ui, vec2};
use std::path::PathBuf;
use studio_core::Error;
use studio_ops::{Room, find_room, free_space};

/// What the system's window for picking a folder says.
const WHERE: &str = "Choose where your library should be";

pub enum Arrival {
    /// Studio is here for the first time.
    New(Suggestion),
    /// The library isn't where it was. Its drive may not be connected.
    Gone {
        folder: PathBuf,
        problem: Option<String>,
    },
}

pub struct Suggestion {
    folder: PathBuf,
    free: Option<u64>,
    /// There's a library in there already.
    known: bool,
    problem: Option<String>,
}

/// What the user wants.
pub enum Next {
    /// Use this folder from now on.
    Use(PathBuf),
    /// Look again whether the library is there.
    Again,
}

/// Lets the user pick a folder for a library. `None` if they changed their mind.
pub fn pick(choose_file: &mut ChooseFile) -> Option<Result<Room, Error>> {
    Some(find_room(&choose_file(Choose::Folder(WHERE))?))
}

/// How much fits there. The folder itself may not exist yet.
pub fn free_at(folder: &std::path::Path) -> Option<u64> {
    folder.ancestors().find_map(free_space)
}

impl Suggestion {
    fn new(folder: PathBuf, known: bool) -> Self {
        Self {
            free: free_at(&folder),
            folder,
            known,
            problem: None,
        }
    }
}

impl Arrival {
    pub fn new(folder: PathBuf) -> Self {
        Self::New(Suggestion::new(folder, false))
    }

    pub fn gone(folder: PathBuf) -> Self {
        Self::Gone {
            folder,
            problem: None,
        }
    }

    /// Says why that didn't work.
    pub fn fail(&mut self, error: &Error) {
        let problem = match self {
            Self::New(suggestion) => &mut suggestion.problem,
            Self::Gone { problem, .. } => problem,
        };
        *problem = Some(error.to_string());
    }

    pub fn show(&mut self, ui: &mut Ui, choose_file: &mut ChooseFile) -> Option<Next> {
        let page = CentralPanel::default().show(ui, |ui| {
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            let middle = Layout::top_down(Align::Center);
            ui.with_layout(middle, |ui| {
                let card = theme::panel().show(ui, |ui| {
                    ui.set_width(560.0);
                    let inside = Layout::top_down(Align::Min);
                    let shown = ui.allocate_ui_with_layout(vec2(560.0, 0.0), inside, |ui| {
                        self.show_card(ui, choose_file)
                    });
                    shown.inner
                });
                card.inner
            })
            .inner
        });
        page.inner
    }

    fn show_card(&mut self, ui: &mut Ui, choose_file: &mut ChooseFile) -> Option<Next> {
        let mut next = None;
        match self {
            Self::New(suggestion) => {
                ui.heading("Welcome to Vocs 3D Studio");
                ui.label("Where should your library be?");
                ui.weak(
                    "It has your models with all their versions, and your print files, so it can \
                     get large. You can move it later.",
                );
                ui.add_space(6.0);
                let free = suggestion.free.map(file_size);
                let free = free.map_or(String::new(), |free| format!(" ({free} free)"));
                ui.strong(format!("{}{free}", suggestion.folder.display()));
                if suggestion.known {
                    ui.label("There's a library in there already. Studio will open that one.");
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if main_button(ui, "Use this folder").clicked() {
                        next = Some(Next::Use(suggestion.folder.clone()));
                    }
                    if ui.button("Choose another folder…").clicked() {
                        match pick(choose_file) {
                            None => {}
                            Some(Ok(Room::Free(folder))) => {
                                *suggestion = Suggestion::new(folder, false);
                            }
                            Some(Ok(Room::Library(folder))) => {
                                *suggestion = Suggestion::new(folder, true);
                            }
                            Some(Err(error)) => suggestion.problem = Some(error.to_string()),
                        }
                    }
                });
                show_problem(ui, suggestion.problem.as_deref());
            }
            Self::Gone { folder, problem } => {
                ui.heading("Your library isn't there");
                ui.label(format!("It was in {}.", folder.display()));
                ui.weak(
                    "If that's on another drive, connect it and look again. If you moved the \
                     library yourself, choose the folder that it's in now.",
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if main_button(ui, "Look again").clicked() {
                        next = Some(Next::Again);
                    }
                    if ui.button("Choose its folder…").clicked() {
                        match pick(choose_file) {
                            None => {}
                            Some(Ok(Room::Library(folder))) => next = Some(Next::Use(folder)),
                            Some(Ok(Room::Free(_))) => {
                                *problem = Some("There's no library in that folder.".to_owned());
                            }
                            Some(Err(error)) => *problem = Some(error.to_string()),
                        }
                    }
                });
                show_problem(ui, problem.as_deref());
            }
        }
        next
    }
}

fn show_problem(ui: &mut Ui, problem: Option<&str>) {
    if let Some(problem) = problem {
        ui.colored_label(theme::ERROR, problem);
    }
}
