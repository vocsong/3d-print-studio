//! What Studio did, and print files from elsewhere that the user wants to keep.

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, PRINT_FILE, Working},
    exports::Exports,
    printers::{rate, words},
    text::{ago, ago_seconds, duration, file_size, money},
    theme::{self, main_button, named_button},
};
use eframe::egui::{Id, Modal, Ui};
use std::{cmp::Reverse, collections::HashMap};
use studio_core::{
    Asset, AssetId, Error, Job, JobId, JobState, ProjectId, Record, RecordId, Store,
};
use studio_import::{IMPORT, import_request, is_sliced};
use studio_ops::filament::{Used, forget_used, used};
use studio_printer::{Past, PastPrint, records::Verdict};
use studio_slicer::{SLICE, Slice, slice_request, slice_result};

/// How many entries to add each time.
const PAGE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Done,
    Prints,
    Files,
}

#[derive(Default)]
pub struct HistoryPage {
    tab: Tab,
    /// How many entries to show, in whole pages.
    pages: usize,
    loaded: Option<Loaded>,
    /// A print file that's being copied.
    keeping: Option<Working<()>>,
    /// One to delete, while it asks about that.
    asking: Option<Asset>,
    deleting: Option<Working<()>>,
    problem: Option<String>,
}

/// What the page shows, read again when something changes.
struct Loaded {
    /// Of the library, and of the printers.
    changes: (u64, u64),
    tab: Tab,
    pages: usize,
    entries: Entries,
    more: bool,
}

enum Entries {
    Done(Vec<Entry>),
    Prints(Vec<Print>),
    Files(Vec<Asset>),
}

/// Something that was printed.
struct Print {
    /// `None` if only the user said so.
    past: Option<Past>,
    /// Its sliced file is still there.
    sliced: bool,
    /// The filament that it took, and what that cost.
    used: Option<Record<Used>>,
}

/// Every print, the newest first.
fn read_prints(engine: &Engine) -> Result<Vec<Print>, Error> {
    let (mut known, mut all) = (HashMap::new(), Vec::new());
    for (print, used) in used(&engine.store)? {
        match print {
            Some(print) => drop(known.insert(print, used)),
            None => all.push(Print {
                past: None,
                sliced: false,
                used: Some(used),
            }),
        }
    }
    for past in engine.printers.past() {
        all.push(Print {
            used: known.remove(&past.id),
            past: Some(past),
            sliced: false,
        });
    }
    // Both are numbered together.
    let number = |print: &Print| {
        let used = print.used.as_ref().map(|used| used.id);
        print.past.as_ref().map(|past| past.id).or(used)
    };
    all.sort_by_key(|print| Reverse(number(print)));
    Ok(all)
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
    /// How a print of this printer turned out.
    Rate(RecordId, RecordId, Verdict),
    /// To delete a print file, once the user is sure.
    Delete(Asset),
    /// To take back what the user said about a print.
    Forget(RecordId),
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
    /// Opened at the prints.
    pub fn prints() -> Self {
        Self {
            tab: Tab::Prints,
            ..Self::default()
        }
    }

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
        if let Some(Some(answer)) = self.deleting.as_ref().map(Working::answer) {
            self.deleting = None;
            self.problem = answer.err();
        }
        self.load(engine);
        self.ask(ui, engine);
        ui.heading("History");
        ui.horizontal(|ui| {
            for (tab, name) in [
                (Tab::Done, "What was done"),
                (Tab::Prints, "Prints"),
                (Tab::Files, "Print files"),
            ] {
                if ui.selectable_label(self.tab == tab, name).clicked() {
                    (self.tab, self.pages, self.problem) = (tab, 1, None);
                }
            }
        });
        if self.tab == Tab::Files {
            self.show_keep(ui, engine, choose_file);
        }
        theme::sometimes(ui, |ui| {
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
        });
        ui.add_space(4.0);
        let loaded = self.loaded.as_ref().filter(|l| l.tab == self.tab)?;
        let wish = match &loaded.entries {
            Entries::Done(entries) => show_done(ui, entries),
            Entries::Prints(prints) => show_prints(ui, prints),
            Entries::Files(files) => show_files(ui, files, self.deleting.is_some()),
        };
        if loaded.more && ui.button("Show older ones").clicked() {
            self.pages += 1;
        }
        match wish? {
            Wish::Go(go) => return Some(go),
            Wish::Cancel(job) => engine.cancel(job),
            Wish::Rate(printer, print, verdict) => {
                let done = engine.printers.rate(printer, print, verdict);
                self.problem = done.err().map(|problem| problem.to_string());
            }
            Wish::Copy(file, name, ending) => {
                exports.choose_copy(engine, choose_file, file, &name, ending);
            }
            Wish::Delete(file) => self.asking = Some(file),
            Wish::Forget(used) => {
                let done = engine.step(|changes| forget_used(changes, used));
                self.problem = done.err().map(|error| error.to_string());
            }
        }
        None
    }

    fn ask(&mut self, ui: &Ui, engine: &Engine) {
        let Some(file) = self.asking.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("history")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            ui.strong(format!("Delete {} for good?", file.filename));
            ui.label("Studio's copy goes. The file that you picked for it stays where it is.");
            let mut choice = None;
            ui.horizontal(|ui| {
                if main_button(ui, "Delete it for good").clicked() {
                    choice = Some(true);
                }
                if ui.button("Not now").clicked() {
                    choice = Some(false);
                }
            });
            choice
        });
        match shown.inner {
            Some(true) => self.deleting = Some(engine.delete_print_file(file.id)),
            None if !shown.should_close() => self.asking = Some(file),
            _ => {}
        }
    }

    fn load(&mut self, engine: &Engine) {
        self.pages = self.pages.max(1);
        let printers = match self.tab {
            Tab::Prints => engine.printers.changes(),
            _ => 0,
        };
        let changes = (engine.changes(), printers);
        let now = |loaded: &Loaded| (loaded.changes, loaded.tab, loaded.pages);
        if self.loaded.as_ref().map(now) == Some((changes, self.tab, self.pages)) {
            return;
        }
        let wanted = self.pages * PAGE;
        let read = || -> Result<(Entries, bool), Error> {
            // One more than wanted, to know whether there are more.
            let limit = wanted as u32 + 1;
            if self.tab == Tab::Files {
                let mut files = engine.store.recent_assets(PRINT_FILE, limit)?;
                let more = files.len() > wanted;
                files.truncate(wanted);
                return Ok((Entries::Files(files), more));
            }
            if self.tab == Tab::Prints {
                let mut prints = read_prints(engine)?;
                let more = prints.len() > wanted;
                prints.truncate(wanted);
                for print in &mut prints {
                    if let Some(PastPrint::Ours(body)) = print.past.as_ref().map(|past| &past.what)
                    {
                        print.sliced = engine.store.job(JobId(body.slice)).is_ok();
                    }
                }
                return Ok((Entries::Prints(prints), more));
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
                    tab: self.tab,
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
        theme::row(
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
                            if button(ui, "Print it") {
                                wish = Some(Wish::Go(Go::Print(entry.job.id, None)));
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

fn show_prints(ui: &mut Ui, prints: &[Print]) -> Option<Wish> {
    if prints.is_empty() {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            ui.strong("Nothing yet.");
            ui.weak("What your printers print is listed here.");
        });
    }
    let mut wish = None;
    for print in prints {
        let used = print.used.as_ref();
        wish = match (&print.past, used) {
            (Some(past), _) => show_print(ui, past, print.sliced, used),
            (None, Some(used)) => show_by_hand(ui, used),
            (None, None) => None,
        }
        .or(wish);
    }
    wish
}

/// Such as "45.2 g of PLA, SGD 1.25".
fn took(used: &Used) -> String {
    let Used {
        grams, material, ..
    } = used;
    let money = used.money().map(|amount| format!(", {}", money(amount)));
    let took = format!("{grams:.1} g of {material}{}", money.unwrap_or_default());
    if used.simulated {
        format!("It would have taken {took}")
    } else {
        took
    }
}

/// Something that the user printed without a printer that Studio knows.
fn show_by_hand(ui: &mut Ui, used: &Record<Used>) -> Option<Wish> {
    let (name, mut wish) = (&used.body.name, None);
    theme::row(
        ui,
        name,
        |ui| {
            ui.weak(format!("You printed it {}", ago_seconds(used.body.at)));
            ui.weak(took(&used.body));
        },
        |ui| {
            if named_button(ui, "Take it back", &format!("Take it back: {name}")) {
                wish = Some(Wish::Forget(used.id));
            }
        },
    );
    wish
}

fn show_print(
    ui: &mut Ui,
    print: &Past,
    sliced: bool,
    used: Option<&Record<Used>>,
) -> Option<Wish> {
    let elsewhere = matches!(print.what, PastPrint::Elsewhere(_));
    let (name, how, note, seen, result, slice) = match &print.what {
        PastPrint::Ours(body) => (
            &body.name[..],
            words::how_far(body),
            body.note.as_deref(),
            body.seen,
            body.result,
            sliced.then_some(JobId(body.slice)),
        ),
        PastPrint::Elsewhere(body) => (
            used.map_or("A print that didn't come from here", |used| &used.body.name),
            words::seen(body.seen),
            None,
            Some(body.seen),
            body.result,
            None,
        ),
    };
    let (mut wish, mut rated) = (None, None);
    theme::row(
        ui,
        name,
        |ui| {
            ui.weak(format!("{}: {how}", print.printer_name));
            if let Some(note) = note {
                ui.label(note);
            }
            if let Some(used) = used {
                ui.weak(took(&used.body));
            }
            if print.present {
                ui.horizontal(|ui| rated = rate(ui, name, seen, result));
            } else if let Some(result) = result {
                ui.weak(words::verdict(result));
            }
            if slice.is_none() && !elsewhere {
                ui.weak("Its sliced file was deleted.");
            }
        },
        |ui| {
            if let Some(slice) = slice {
                if named_button(ui, "Print again", &format!("Print {name} again")) {
                    wish = Some(Wish::Go(Go::Print(slice, Some(print.id))));
                }
                if named_button(ui, "See the layers", &format!("See the layers: {name}")) {
                    wish = Some(Wish::Go(Go::Layers(slice)));
                }
            }
            let over = seen.filter(|seen| elsewhere && seen.is_over());
            match (used, over) {
                (None, Some(seen)) if ui.button("Say what it was…").clicked() => {
                    let print = Some((print.id, seen.at));
                    wish = Some(Wish::Go(Go::Printed(None, print)));
                }
                (Some(used), Some(_))
                    if named_button(ui, "It wasn't that", &format!("It wasn't {name}")) =>
                {
                    wish = Some(Wish::Forget(used.id));
                }
                _ => {}
            }
        },
    );
    rated
        .map(|verdict| Wish::Rate(print.printer, print.id, verdict))
        .or(wish)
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

fn show_files(ui: &mut Ui, files: &[Asset], busy: bool) -> Option<Wish> {
    let mut wish = None;
    for file in files {
        let name = &file.filename;
        let kept = ago(&file.created_at);
        theme::row(
            ui,
            name,
            |ui| {
                ui.weak(format!("{}, kept {kept}", file_size(file.size)))
                    .on_hover_text(format!("SHA-256: {}", file.sha256));
            },
            |ui| {
                if busy {
                    ui.disable();
                }
                if named_button(ui, "Delete it…", &format!("Delete it: {name}")) {
                    wish = Some(Wish::Delete(file.clone()));
                }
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
