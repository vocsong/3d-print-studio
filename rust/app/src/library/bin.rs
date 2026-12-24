//! Projects that the user doesn't want any more. They can go back until they're deleted.

use crate::{
    engine::{Engine, Working},
    text::{ago, file_size, plural},
    theme::{self, main_button, named_button},
};
use eframe::egui::{self, Id, Modal, Ui};
use studio_core::{Amount, Error, Project, ProjectId};

#[derive(Default)]
pub struct Bin {
    /// Read again when something changes.
    projects: Vec<Project>,
    changes: u64,
    /// Which ones the user wants to delete, while it asks about that.
    asking: Option<Vec<Project>>,
    deleting: Option<Deleting>,
    /// What came of that, or what went wrong.
    ended: Option<Result<String, String>>,
}

struct Deleting {
    projects: usize,
    work: Working<Amount>,
}

pub fn put_back(engine: &Engine, id: ProjectId) -> Result<(), Error> {
    engine.step(|changes| changes.take_out_of_bin(id))
}

impl Bin {
    /// Says whether the user is done here.
    pub fn show(&mut self, ui: &mut Ui, engine: &Engine) -> bool {
        self.receive();
        if self.changes != engine.changes() {
            self.changes = engine.changes();
            match engine.store.bin() {
                Ok(projects) => self.projects = projects,
                Err(error) => self.ended = Some(Err(error.to_string())),
            }
        }
        let back = ui.button("Back to library").clicked();
        let busy = self.deleting.is_some();
        ui.horizontal(|ui| {
            ui.heading("Bin");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let some = !busy && !self.projects.is_empty();
                let empty = ui.add_enabled(some, egui::Button::new("Empty the bin…"));
                if empty.clicked() {
                    self.asking = Some(self.projects.clone());
                }
            });
        });
        ui.weak("Projects stay here, with everything that belongs to them, until you delete them.");
        ui.add_space(6.0);
        theme::sometimes(ui, |ui| {
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Deleting…");
                });
            }
            match &self.ended {
                Some(Ok(text)) => drop(ui.label(text)),
                Some(Err(problem)) => drop(ui.colored_label(theme::ERROR, problem)),
                None => {}
            }
        });
        if self.projects.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.strong("The bin is empty."));
        }
        let mut out = None;
        for project in &self.projects {
            let title = &project.title;
            theme::row(
                ui,
                title,
                |ui| {
                    let since = project.binned_at.as_deref().unwrap_or_default();
                    ui.weak(format!("Put here {}", ago(since)));
                },
                |ui| {
                    if busy {
                        ui.disable();
                    }
                    // Screen readers need to know which project each button is for.
                    if named_button(ui, "Delete it…", &format!("Delete {title}")) {
                        self.asking = Some(vec![project.clone()]);
                    }
                    if named_button(ui, "Put it back", &format!("Put {title} back")) {
                        out = Some(project.id);
                    }
                },
            );
        }
        if let Some(id) = out {
            let done = put_back(engine, id);
            self.ended = done.err().map(|error| Err(error.to_string()));
        }
        self.ask(ui, engine);
        back
    }

    fn receive(&mut self) {
        let answer = |deleting: &Deleting| Some((deleting.projects, deleting.work.answer()?));
        if let Some((projects, answer)) = self.deleting.as_ref().and_then(answer) {
            self.deleting = None;
            self.ended = Some(answer.map(|room| {
                let are = if projects == 1 { "is" } else { "are" };
                let (what, room) = (plural(projects, "project"), file_size(room.bytes));
                format!("{what} {are} gone. That made {room} of room.")
            }));
        }
    }

    fn ask(&mut self, ui: &Ui, engine: &Engine) {
        let Some(asking) = self.asking.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("bin")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            let (question, what) = match &asking[..] {
                [project] => (format!("Delete {} for good?", project.title), "it"),
                all => {
                    let all = plural(all.len(), "project");
                    (format!("Delete {all} for good?"), "them")
                }
            };
            ui.strong(question);
            ui.label(format!(
                "All versions and files go, and what was sliced from {what}. There's no way back. \
                 What was printed stays in the history."
            ));
            let mut choice = None;
            ui.horizontal(|ui| {
                if main_button(ui, &format!("Delete {what} for good")).clicked() {
                    choice = Some(true);
                }
                if ui.button("Not now").clicked() {
                    choice = Some(false);
                }
            });
            choice
        });
        match shown.inner {
            Some(true) => {
                let ids: Vec<_> = asking.iter().map(|project| project.id).collect();
                self.ended = None;
                self.deleting = Some(Deleting {
                    projects: ids.len(),
                    work: engine.delete_projects(ids),
                });
            }
            None if !shown.should_close() => self.asking = Some(asking),
            _ => {}
        }
    }
}
