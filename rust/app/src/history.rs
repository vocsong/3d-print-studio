//! What Studio did, and print files from elsewhere that the user wants to keep.

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, PRINT_FILE, Working},
    exports::Exports,
    text::{ago, duration, file_size},
    theme::{self, main_button, named_button},
};
use eframe::egui::{Align, Label, Layout, RichText, Ui, vec2};
use studio_core::{Asset, AssetId, Error, Job, JobId, JobState, ProjectId, Store};
use studio_import::{IMPORT, import_request, is_sliced};
use studio_slicer::{SLICE, Slice, slice_request, slice_result};

/// How many entries to add each time.
const PAGE: usize = 50;

#[derive(Default)]
pub struct HistoryPage {
    files: bool,
    /// How many entries to show, in whole pages.
    pages: usize,
    loaded: Option<Loaded>,
    /// A print file that's being copied.
    keeping: Option<Working<()>>,
    problem: Option<String>,
}

/// What the page shows, read again when something changes.
struct Loaded {
    changes: u64,
    files: bool,
    pages: usize,
    entries: Entries,
    more: bool,
}

enum Entries {
    Done(Vec<Entry>),
    Files(Vec<Asset>),
}

struct Entry {
    job: Job,
    name: String,
    /// Where it belongs now, if that's still there.
    project: Option<(ProjectId, String)>,
    what: What,
}

enum What {
    Import {
        /// It was added to a project that was there already.
        added: bool,
    },
    Slice {
        plate: String,
        slice: Option<Box<Slice<i64>>>,
    },
}

/// What the user wants done with an entry.
enum Wish {
    Go(Go),
    Cancel(JobId),
    /// To save this file under this name, which has this ending.
    Copy(AssetId, String, &'static str),
}

fn describe(store: &Store, job: Job) -> Result<Option<Entry>, Error> {
    let (name, project, what) = match &job.kind[..] {
        IMPORT => {
            let request = import_request(store, &job)?;
            let into = request.into_project();
            let made = job.result.as_ref().and_then(|r| r["project"].as_i64());
            let project = into.or(made.map(ProjectId));
            let added = into.is_some();
            (request.file_name, project, What::Import { added })
        }
        SLICE => {
            let request = slice_request(&job)?;
            let done = job.state == JobState::Completed;
            let slice = done.then(|| slice_result(&job)).transpose()?;
            let what = What::Slice {
                plate: request.plate,
                slice: slice.map(Box::new),
            };
            (request.name, Some(ProjectId(request.project)), what)
        }
        // From a newer version.
        _ => return Ok(None),
    };
    let project = project.and_then(|id| Some((id, store.project(id).ok()?.title)));
    Ok(Some(Entry {
        job,
        name,
        project,
        what,
    }))
}

impl HistoryPage {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        exports: &mut Exports,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        if let Some(Some(answer)) = self.keeping.as_ref().map(Working::answer) {
            self.keeping = None;
            self.problem = answer.err();
        }
        self.load(engine);
        ui.heading("History");
        ui.horizontal(|ui| {
            for (files, name) in [(false, "What was done"), (true, "Print files")] {
                if ui.selectable_label(self.files == files, name).clicked() {
                    (self.files, self.pages, self.problem) = (files, 1, None);
                }
            }
        });
        if self.files {
            self.show_keep(ui, engine, choose_file);
        }
        theme::sometimes(ui, |ui| {
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
        });
        ui.add_space(4.0);
        let loaded = self.loaded.as_ref().filter(|l| l.files == self.files)?;
        let wish = match &loaded.entries {
            Entries::Done(entries) => show_done(ui, entries),
            Entries::Files(files) => show_files(ui, files),
        };
        if loaded.more && ui.button("Show older ones").clicked() {
            self.pages += 1;
        }
        match wish? {
            Wish::Go(go) => return Some(go),
            Wish::Cancel(job) => engine.cancel(job),
            Wish::Copy(file, name, ending) => {
                exports.choose_copy(engine, choose_file, file, &name, ending);
            }
        }
        None
    }

    fn load(&mut self, engine: &Engine) {
        self.pages = self.pages.max(1);
        let changes = engine.changes();
        let now = |loaded: &Loaded| (loaded.changes, loaded.files, loaded.pages);
        if self.loaded.as_ref().map(now) == Some((changes, self.files, self.pages)) {
            return;
        }
        let wanted = self.pages * PAGE;
        let read = || -> Result<(Entries, bool), Error> {
            // One more than wanted, to know whether there are more.
            let limit = wanted as u32 + 1;
            if self.files {
                let mut files = engine.store.recent_assets(PRINT_FILE, limit)?;
                let more = files.len() > wanted;
                files.truncate(wanted);
                return Ok((Entries::Files(files), more));
            }
            let mut jobs = engine.store.recent_jobs(limit)?;
            let more = jobs.len() > wanted;
            jobs.truncate(wanted);
            let mut entries = Vec::new();
            for job in jobs {
                // One that can't be read doesn't hide the others.
                entries.extend(describe(&engine.store, job).ok().flatten());
            }
            Ok((Entries::Done(entries), more))
        };
        match read() {
            Ok((entries, more)) => {
                self.loaded = Some(Loaded {
                    changes,
                    files: self.files,
                    pages: self.pages,
                    entries,
                    more,
                });
            }
            Err(error) => {
                self.problem = Some(error.to_string());
                // Keeps showing what it had, and tries again after the next change.
                if let Some(loaded) = &mut self.loaded {
                    (loaded.changes, loaded.pages) = (changes, self.pages);
                }
            }
        }
    }

    fn show_keep(&mut self, ui: &mut Ui, engine: &Engine, choose_file: &mut ChooseFile) {
        ui.weak(
            "Sliced files from elsewhere that you want to keep. Studio doesn't look into them, so \
             it can't show or print them.",
        );
        ui.horizontal(|ui| {
            let busy = self.keeping.is_some();
            let keep = ui.add_enabled_ui(!busy, |ui| main_button(ui, "Keep a file"));
            if keep.inner.clicked()
                && let Some(path) = choose_file(Choose::PrintFile)
            {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if is_sliced(&name) {
                    self.keeping = Some(engine.keep_print_file(path));
                    self.problem = None;
                } else {
                    let text = "Choose a file whose name ends with .gcode or .gcode.3mf.";
                    self.problem = Some(text.to_owned());
                }
            }
            if busy {
                ui.spinner();
                ui.label("Copying it…");
            }
        });
    }
}

/// A card with what it's about on the left, and buttons on the right.
fn card(ui: &mut Ui, name: &str, about: impl FnOnce(&mut Ui), buttons: impl FnOnce(&mut Ui)) {
    theme::panel().show(ui, |ui| {
        // As high as what's in it, not as the page.
        let size = vec2(ui.available_width(), 0.0);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Min), |ui| {
            buttons(ui);
            let size = vec2(ui.available_width(), 0.0);
            ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                ui.add(Label::new(RichText::new(name).strong()).truncate());
                about(ui);
            });
        });
    });
}

fn show_done(ui: &mut Ui, entries: &[Entry]) -> Option<Wish> {
    if entries.is_empty() {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            ui.strong("Nothing yet.");
            ui.weak("What you import and slice is listed here.");
        });
    }
    let mut wish = None;
    for entry in entries {
        let name = &entry.name;
        card(
            ui,
            name,
            |ui| entry.show(ui),
            |ui| {
                let button = |ui: &mut Ui, text: &str| {
                    // Screen readers need to know which one each button is for.
                    named_button(ui, text, &format!("{text}: {name}"))
                };
                if matches!(entry.job.state, JobState::Queued | JobState::Running) {
                    if entry.job.cancel_requested {
                        ui.weak("Cancelling…");
                    } else if button(ui, "Cancel") {
                        wish = Some(Wish::Cancel(entry.job.id));
                    }
                    return;
                }
                let project = entry.project.as_ref().map(|(id, _)| *id);
                match (&entry.what, project) {
                    (What::Import { .. }, Some(id)) => {
                        if button(ui, "Open it") {
                            wish = Some(Wish::Go(Go::Project(id)));
                        }
                    }
                    (What::Slice { plate, slice }, project) => {
                        if let Some(id) = project
                            && button(ui, "Open the plate")
                        {
                            wish = Some(Wish::Go(Go::Slicing(id, plate.clone())));
                        }
                        if let Some(slice) = slice {
                            if button(ui, "Save the sliced file") {
                                let file = AssetId(slice.file);
                                wish = Some(Wish::Copy(file, name.clone(), "gcode.3mf"));
                            }
                            if button(ui, "See the layers") {
                                wish = Some(Wish::Go(Go::Layers(entry.job.id)));
                            }
                        }
                    }
                    (What::Import { .. }, None) => {}
                }
            },
        );
    }
    wish
}

impl Entry {
    /// What happened, and when.
    fn show(&self, ui: &mut Ui) {
        let when = ago(&self.job.updated_at);
        let title = self.project.as_ref().map(|(_, title)| &title[..]);
        let said = match (self.job.state, &self.what) {
            (JobState::Queued, _) => "Waiting its turn".to_owned(),
            (JobState::Running, What::Import { .. }) => "Being read".to_owned(),
            (JobState::Running, What::Slice { .. }) => "Being sliced".to_owned(),
            (JobState::Completed, What::Import { added }) => match (added, title) {
                (true, Some(title)) => format!("Added to {title} {when}"),
                (false, Some(title)) => format!("Imported {when}. It's in {title}."),
                (_, None) => format!("Imported {when}"),
            },
            (JobState::Completed, What::Slice { slice, .. }) => {
                let facts = slice.as_ref().map_or_else(String::new, |slice| {
                    let (seconds, grams) = (slice.summary.seconds, slice.summary.grams);
                    let material = &slice.profile.material;
                    format!(
                        ". It takes {} and {grams:.1} g of {material}.",
                        duration(seconds)
                    )
                });
                format!("Sliced {when}{facts}")
            }
            (JobState::Cancelled, _) => format!("Cancelled {when}"),
            (JobState::Failed, what) => {
                let not = match what {
                    What::Import { .. } => "It wasn't imported",
                    What::Slice { .. } => "It wasn't sliced",
                };
                let reason = self.job.error.as_deref().unwrap_or("It didn't work.");
                ui.colored_label(theme::ERROR, format!("{not}. {reason}"));
                format!("Tried {when}")
            }
        };
        ui.weak(said);
    }
}

fn show_files(ui: &mut Ui, files: &[Asset]) -> Option<Wish> {
    let mut wish = None;
    for file in files {
        let name = &file.filename;
        let kept = ago(&file.created_at);
        card(
            ui,
            name,
            |ui| {
                ui.weak(format!("{}, kept {kept}", file_size(file.size)))
                    .on_hover_text(format!("SHA-256: {}", file.sha256));
            },
            |ui| {
                if named_button(ui, "Save a copy", &format!("Save a copy: {name}")) {
                    let ending = if name.to_lowercase().ends_with(".3mf") {
                        "gcode.3mf"
                    } else {
                        "gcode"
                    };
                    // A character that's cut in half would mean that the name doesn't end like that.
                    let start = name.len() - ending.len() - 1;
                    let start = name.get(..start).unwrap_or(name).to_owned();
                    wish = Some(Wish::Copy(file.id, start, ending));
                }
            },
        );
    }
    wish
}
