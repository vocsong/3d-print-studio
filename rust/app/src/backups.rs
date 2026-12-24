//! Backups of the whole library: making one, and going back to one. That can take a while, so it goes
//! on whatever page is open, and the sidebar says how far it is.

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, Working},
    text::{ago, file_size, plural, today},
    theme::{self, main_button},
};
use eframe::egui::{Id, Modal, ProgressBar, Ui};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use studio_core::{Error, OldLibrary, Store, Unused};
use studio_ops::{
    BACKUP_ENDING, BackupFacts, backup_name, go_back, look_at_backup, restore_backup, write_backup,
};

#[derive(Default)]
pub struct Backups {
    now: Option<Now>,
    /// What came of the last one.
    ended: Option<Result<String, String>>,
    asking: Option<Asking>,
    /// Another library is ready to be used.
    ready: Option<bool>,
}

/// What's going on.
struct Now {
    what: &'static str,
    work: Working<String>,
    steps: Option<Arc<Steps>>,
}

/// How far it is, in bytes.
#[derive(Default)]
struct Steps {
    done: AtomicU64,
    all: AtomicU64,
}

/// What the user has to be sure about.
enum Asking {
    Restore(PathBuf, BackupFacts),
    Delete(OldLibrary),
    /// Files that nothing uses.
    Tidy(Unused),
}

/// When a library was replaced, such as `2026-12-24 12:35`. Its name also has seconds, and no colons
/// because not every system takes those.
pub fn until(old: &OldLibrary) -> String {
    let time = old.name.get(11..16).unwrap_or_default();
    let day = old.name.get(..10).unwrap_or(&old.name);
    format!("{day} {}", time.replace('.', ":"))
}

impl Steps {
    fn set(&self, done: u64, all: u64) {
        self.done.store(done, Ordering::Relaxed);
        self.all.store(all, Ordering::Relaxed);
    }

    fn share(&self) -> f32 {
        let all = self.all.load(Ordering::Relaxed).max(1);
        self.done.load(Ordering::Relaxed) as f32 / all as f32
    }
}

impl Backups {
    /// Whether something is going on, or waits for the user.
    pub fn is_busy(&self) -> bool {
        self.now.is_some() || self.asking.is_some()
    }

    fn start(
        &mut self,
        engine: &Engine,
        what: &'static str,
        task: impl FnOnce(&Store, &Steps, &dyn Fn() -> Result<(), Error>) -> Result<String, Error>
        + Send
        + 'static,
    ) {
        let steps = Arc::new(Steps::default());
        let own = steps.clone();
        let work = engine.work(true, move |store, check| task(store, &own, check));
        self.ended = None;
        self.now = Some(Now {
            what,
            work,
            steps: Some(steps),
        });
    }

    /// Asks where a new backup goes, and makes it.
    pub fn write(&mut self, engine: &Engine, choose_file: &mut ChooseFile) {
        let name = backup_name(&today()).display().to_string();
        let ending = BACKUP_ENDING;
        let Some(path) = choose_file(Choose::Save { name, ending }) else {
            return;
        };
        let right = path
            .extension()
            .is_some_and(|found| found.eq_ignore_ascii_case(ending));
        if !right {
            self.ended = Some(Err(format!("Its name has to end with .{ending}.")));
            return;
        }
        self.start(engine, "Making a backup…", move |store, steps, check| {
            let progress = |done, all| steps.set(done, all);
            let facts = write_backup(store, &path, &progress, check)?;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Ok(format!(
                "{name} is complete. It has {} in it.",
                plural(facts.projects as usize, "project")
            ))
        });
    }

    /// Lets the user pick a backup, and asks whether it's the right one.
    pub fn choose(&mut self, choose_file: &mut ChooseFile) {
        let Some(path) = choose_file(Choose::Backup) else {
            return;
        };
        self.ended = None;
        match look_at_backup(&path) {
            Ok(facts) => self.asking = Some(Asking::Restore(path, facts)),
            Err(error) => self.ended = Some(Err(error.to_string())),
        }
    }

    /// Uses a library again that was replaced.
    pub fn go_back(&mut self, engine: &Engine, name: String) {
        self.start(
            engine,
            "Looking through the old library…",
            move |store, _, _| {
                go_back(store, &name)?;
                Ok("The old library can be used again.".to_owned())
            },
        );
    }

    pub fn ask_to_delete(&mut self, old: OldLibrary) {
        self.asking = Some(Asking::Delete(old));
    }

    pub fn ask_to_tidy(&mut self, unused: Unused) {
        self.asking = Some(Asking::Tidy(unused));
    }

    /// Notices when it's done.
    pub fn receive(&mut self) {
        if let Some(answer) = self.now.as_ref().and_then(|now| now.work.answer()) {
            (self.now, self.ended, self.ready) = (None, Some(answer), None);
        }
    }

    pub fn going_on(&self) -> Option<String> {
        let now = self.now.as_ref()?;
        Some(now.what.trim_end_matches('…').to_owned())
    }

    pub fn failures(&self) -> usize {
        usize::from(matches!(self.ended, Some(Err(_))))
    }

    /// Goes in the sidebar, like imports.
    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        self.ask(ui, engine);
        self.receive();
        let ready = *self
            .ready
            .get_or_insert_with(|| engine.store.is_new_library_ready());
        let mut go = None;
        if let Some(now) = &self.now {
            let mut stop = false;
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(now.what);
                if let Some(steps) = &now.steps {
                    let share = steps.share();
                    let bar = ProgressBar::new(share).text(format!("{:.0}%", share * 100.0));
                    ui.add(bar);
                }
                stop = ui.button("Stop it").clicked();
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
            });
            if stop {
                self.now = None;
            }
        }
        if let Some(ended) = &self.ended {
            let mut seen = false;
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                match ended {
                    Ok(text) => ui.label(text),
                    Err(problem) => ui.colored_label(theme::ERROR, problem),
                };
                seen = ui.button("Dismiss").clicked();
            });
            if seen {
                self.ended = None;
            }
        }
        if ready && self.now.is_none() {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label("Another library is ready. Studio has to start over to use it.");
                if main_button(ui, "Start over now").clicked() {
                    go = Some(Go::StartOver);
                }
            });
        }
        go
    }

    fn ask(&mut self, ui: &Ui, engine: &Engine) {
        let Some(asking) = self.asking.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("libraries")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            let sure = match &asking {
                Asking::Restore(_, facts) => {
                    ui.strong("Restore this backup?");
                    ui.label(format!(
                        "It was made {} and has {} in it, {} in all.",
                        ago(&facts.made_at),
                        plural(facts.projects as usize, "project"),
                        file_size(facts.bytes)
                    ));
                    ui.label(
                        "It takes the place of the library you have now. That one is kept, so you \
                         can go back to it.",
                    );
                    ui.weak(
                        "Afterwards your printers wait until you've looked at them, and nothing that \
                         was waiting starts by itself.",
                    );
                    "Restore it"
                }
                Asking::Delete(old) => {
                    ui.strong("Delete this library for good?");
                    ui.label(format!(
                        "It was in use until {}, and is {} large. There's no way back.",
                        until(old),
                        file_size(old.bytes)
                    ));
                    "Delete it for good"
                }
                Asking::Tidy(unused) => {
                    ui.strong(format!(
                        "Delete {} for good?",
                        plural(unused.files, "file")
                    ));
                    ui.label(format!(
                        "They take {}, and no project, slice or print uses them. Such files stay \
                         behind when something is stopped before it's finished.",
                        file_size(unused.bytes)
                    ));
                    "Delete them"
                }
            };
            let mut choice = None;
            ui.horizontal(|ui| {
                if main_button(ui, sure).clicked() {
                    choice = Some(true);
                }
                if ui.button("Not now").clicked() {
                    choice = Some(false);
                }
            });
            choice
        });
        match (shown.inner, asking) {
            (Some(true), Asking::Restore(path, _)) => {
                self.start(
                    engine,
                    "Restoring the backup…",
                    move |store, steps, check| {
                        let progress = |done, all| steps.set(done, all);
                        restore_backup(store, &path, &progress, check)?;
                        Ok("Everything in the backup is there.".to_owned())
                    },
                );
            }
            (Some(true), Asking::Delete(old)) => {
                self.start(engine, "Deleting the old library…", move |store, _, _| {
                    store.delete_old_library(&old.name)?;
                    Ok("The old library is gone.".to_owned())
                });
            }
            (Some(true), Asking::Tidy(_)) => {
                self.start(engine, "Deleting what nothing uses…", |store, _, _| {
                    let gone = store.delete_unused()?;
                    let (files, size) = (plural(gone.files, "file"), file_size(gone.bytes));
                    Ok(format!("Studio deleted {files} of {size}."))
                });
            }
            (None, asking) if !shown.should_close() => self.asking = Some(asking),
            _ => {}
        }
    }
}
