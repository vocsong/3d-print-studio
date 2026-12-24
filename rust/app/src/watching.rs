//! Looks in the folder that the user picked for new models, every few seconds.

use crate::{
    Choose, ChooseFile,
    engine::{Engine, Working},
    theme,
};
use eframe::egui::{Context, Ui};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use studio_core::Error;
use studio_ops::{Watcher, watch_folder, watched_folder};

/// A file is only taken if it's the same after this long, so it shouldn't be much shorter.
const STEP: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Watching {
    folder: Option<PathBuf>,
    /// Which state of the library that's from.
    changes: Option<u64>,
    watcher: Arc<Mutex<Watcher>>,
    looking: Option<Working<()>>,
    next: Option<Instant>,
}

impl Watching {
    fn refresh(&mut self, engine: &Engine) {
        let changes = engine.changes();
        if self.changes.replace(changes) != Some(changes) {
            self.folder = watched_folder(&engine.store).unwrap_or_default();
        }
    }

    /// Call this often. It also works while the window is minimized.
    pub fn look(&mut self, context: &Context, engine: &Engine) {
        self.refresh(engine);
        // What went wrong is tried again anyway.
        if self
            .looking
            .as_ref()
            .is_some_and(|work| work.answer().is_some())
        {
            self.looking = None;
        }
        if self.folder.is_none() || self.looking.is_some() {
            return;
        }
        let now = Instant::now();
        let next = self.next.unwrap_or(now);
        if now >= next {
            self.looking = Some(engine.take_new_files(&self.watcher));
            self.next = Some(now + STEP);
        }
        context.request_repaint_after(next.saturating_duration_since(now).max(STEP / 6));
    }

    /// Goes in the settings.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        choose_file: &mut ChooseFile,
        problem: &mut Option<String>,
    ) {
        self.refresh(engine);
        let mut wanted = None;
        let mut choose = || choose_file(Choose::Folder("Which folder should Studio watch?"));
        let mut on = self.folder.is_some();
        if ui
            .checkbox(&mut on, "Import models that appear in a folder")
            .changed()
        {
            wanted = match on {
                true => choose().map(Some),
                false => Some(None),
            };
        }
        if let Some(folder) = &self.folder {
            ui.horizontal_wrapped(|ui| {
                ui.weak(folder.display().to_string());
                // The one for backups has the same words.
                let name = "Watch another folder…";
                if theme::named_button(ui, name, name) {
                    wanted = choose().map(Some);
                }
            });
        }
        ui.weak(
            "Such as the one for downloads. Each new model becomes a project while Studio is open, or \
             the next time it opens. The file stays where it is. STL files don't say which unit they \
             use, so millimetres count.",
        );
        if let Some(folder) = wanted {
            let saved = begin(engine, folder);
            *problem = saved.err().map(|error| error.to_string());
        }
        if let Some(problem) = problem {
            ui.colored_label(theme::ERROR, problem);
        }
    }
}

fn begin(engine: &Engine, folder: Option<PathBuf>) -> Result<(), Error> {
    let inside = folder.as_ref().is_some_and(|folder| {
        let whole = folder.canonicalize();
        whole.is_ok_and(|whole| whole.starts_with(engine.store.root()))
    });
    if inside {
        return Err(Error::Invalid(
            "That's the library itself. Pick another folder.",
        ));
    }
    engine.step(|changes| watch_folder(changes, folder.as_deref()))
}
