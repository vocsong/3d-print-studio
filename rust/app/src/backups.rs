//! Backups of the whole library: making one, and going back to one. That can take a while, so it goes
//! on whatever page is open, and the sidebar says how far it is.

use crate::{
    Choose, ChooseFile, Go,
    arrival::{free_at, pick},
    engine::{Engine, Working},
    text::{self, OLD_WORK, ago, days_ago, file_size, plural, today},
    theme::{self, main_button},
};
use eframe::egui::{Context, Id, Modal, ProgressBar, Ui};
use std::{
    mem,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use studio_core::{Amount, Error, OldLibrary, Store, delete_library};
use studio_ops::{
    BACKUP_ENDING, BackupFacts, Room, back_up, backup_name, delete_old_work, go_back,
    is_backup_due, look_at_backup, restore_backup, write_backup,
};

#[derive(Default)]
pub struct Backups {
    now: Option<Now>,
    /// What came of the last one that the user asked for.
    ended: Option<Result<String, String>>,
    /// Why the last backup that Studio made by itself didn't work.
    failed: Option<String>,
    asking: Option<Asking>,
    /// Another library is ready to be used.
    ready: Option<bool>,
    moving: Moving,
    /// When it looks again whether it's time for a backup that Studio makes by itself.
    look: Option<Instant>,
}

/// How long until it looks for the first time, and then from one look to the next.
const LOOK: Duration = Duration::from_secs(60);
/// How long it waits when that didn't work, or when the user stopped it.
const LATER: Duration = Duration::from_secs(60 * 60);

/// Where the library goes, if it does.
#[derive(Default)]
enum Moving {
    #[default]
    No,
    /// Its files are being copied there.
    Copying(PathBuf),
    /// Only the last step is left.
    Ready(PathBuf),
}

/// What's going on.
struct Now {
    what: &'static str,
    work: Working<String>,
    steps: Option<Arc<Steps>>,
    /// Nobody asked for it, so there's nothing to say if it works.
    by_itself: bool,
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
    Tidy(Amount),
    /// What was sliced or couldn't be imported long ago.
    OldWork(Amount),
    Move(PathBuf),
    /// A library that was there before it moved.
    Before(PathBuf),
}

/// When a library was replaced, such as `2026-12-24 12:35`. Its name also has seconds, and no colons
/// because not every system takes those.
pub fn until(old: &OldLibrary) -> String {
    let time = old.name.get(11..16).unwrap_or_default();
    let day = old.name.get(..10).unwrap_or(&old.name);
    format!("{day} {}", time.replace('.', ":"))
}

/// Says what came of something. Returns true once the user has seen it.
fn show_ended(ui: &mut Ui, ended: Result<&str, &str>) -> bool {
    let card = theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        match ended {
            Ok(text) => ui.label(text),
            Err(problem) => ui.colored_label(theme::ERROR, problem),
        };
        ui.button("Dismiss").clicked()
    });
    card.inner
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
        let moving = matches!(self.moving, Moving::Ready(_));
        self.now.is_some() || self.asking.is_some() || moving || self.ready == Some(true)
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
            by_itself: false,
        });
    }

    /// Makes a backup if the user wants that by itself and it's time for one.
    pub fn make_if_due(&mut self, context: &Context, engine: &Engine) {
        let now = Instant::now();
        let look = *self.look.get_or_insert(now + LOOK);
        if now < look {
            context.request_repaint_after(look - now);
            return;
        }
        self.look = Some(now + LOOK);
        context.request_repaint_after(LOOK);
        if self.is_busy() || !is_backup_due(&engine.store, text::now()).unwrap_or(false) {
            return;
        }
        // The user may not have read yet what came of the last thing they asked for.
        let ended = self.ended.take();
        self.start(engine, "Making a backup…", |store, steps, check| {
            let progress = |done, all| steps.set(done, all);
            back_up(store, text::now(), &progress, check)?;
            Ok(String::new())
        });
        (self.ended, self.failed) = (ended, None);
        if let Some(now) = &mut self.now {
            now.by_itself = true;
        }
    }

    /// The user has just said how often.
    pub fn look_now(&mut self) {
        self.look = Some(Instant::now());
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
        if let Some(path) = choose_file(Choose::Backup) {
            self.offer(path);
        }
    }

    /// Asks whether this is the right backup.
    pub fn offer(&mut self, path: PathBuf) {
        if self.is_busy() {
            let text = "Studio is busy with your library. Open the backup again after that.";
            self.ended = Some(Err(text.to_owned()));
            return;
        }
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

    /// Lets the user pick another folder for the library, and asks whether it should go there.
    pub fn choose_place(&mut self, engine: &Engine, choose_file: &mut ChooseFile) {
        self.ended = None;
        let picked = match pick(choose_file) {
            None => return,
            Some(Ok(Room::Free(folder))) => Ok(folder),
            Some(Ok(Room::Library(folder))) => Err(format!(
                "There's a library in {} already. Pick another folder.",
                folder.display()
            )),
            Some(Err(error)) => Err(error.to_string()),
        };
        let inside = |folder: &PathBuf| {
            let whole = folder.ancestors().find_map(|f| f.canonicalize().ok());
            whole.is_some_and(|folder| folder.starts_with(engine.store.root()))
        };
        match picked {
            Ok(folder) if inside(&folder) => {
                let text = "That's inside the library. Pick another folder.";
                self.ended = Some(Err(text.to_owned()));
            }
            Ok(folder) => self.asking = Some(Asking::Move(folder)),
            Err(problem) => self.ended = Some(Err(problem)),
        }
    }

    pub fn ask_to_delete_before(&mut self, folder: PathBuf) {
        self.asking = Some(Asking::Before(folder));
    }

    pub fn ask_to_tidy(&mut self, unused: Amount) {
        self.asking = Some(Asking::Tidy(unused));
    }

    pub fn ask_to_delete_old_work(&mut self, old: Amount) {
        self.asking = Some(Asking::OldWork(old));
    }

    /// Notices when it's done.
    pub fn receive(&mut self) {
        if let Some(answer) = self.now.as_ref().and_then(|now| now.work.answer()) {
            self.moving = match (mem::take(&mut self.moving), &answer) {
                (Moving::Copying(to), Ok(_)) => Moving::Ready(to),
                _ => Moving::No,
            };
            self.ready = None;
            if !self.now.take().is_some_and(|now| now.by_itself) {
                self.ended = Some(answer);
            } else if let Err(problem) = answer {
                self.failed = Some(problem);
                self.look = Some(Instant::now() + LATER);
            }
        }
    }

    pub fn going_on(&self) -> Option<String> {
        let now = self.now.as_ref()?;
        Some(now.what.trim_end_matches('…').to_owned())
    }

    pub fn failures(&self) -> usize {
        usize::from(matches!(self.ended, Some(Err(_)))) + usize::from(self.failed.is_some())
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
                (self.now, self.moving) = (None, Moving::No);
                self.look = Some(Instant::now() + LATER);
            }
        }
        if let Some(ended) = &self.ended
            && show_ended(ui, ended.as_deref().map_err(String::as_str))
        {
            self.ended = None;
        }
        if let Some(problem) = &self.failed
            && show_ended(ui, Err(problem))
        {
            self.failed = None;
        }
        if let Moving::Ready(to) = &self.moving {
            let mut stay = false;
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label("Your library can move now. Studio has to start over for that.");
                if main_button(ui, "Move it now").clicked() {
                    go = Some(Go::Move(to.clone()));
                }
                stay = ui.button("Leave it here").clicked();
            });
            if stay {
                self.moving = Moving::No;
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
                Asking::OldWork(old) => {
                    ui.strong("Delete old files for good?");
                    ui.label(format!(
                        "That makes {} of room. What goes is {} from more than {OLD_WORK} days ago \
                         that Studio sliced or couldn't import, and what the history says about \
                         that. Your projects stay as they are, and their plates can be sliced \
                         again. What a printer still waits for stays too.",
                        file_size(old.bytes),
                        plural(old.files, "file")
                    ));
                    "Delete the old files"
                }
                Asking::Move(to) => {
                    ui.strong("Move your library?");
                    ui.label(format!("It goes to {}.", to.display()));
                    let free = free_at(to).map(file_size);
                    ui.weak(free.map_or(String::new(), |free| format!("There's {free} free.")));
                    ui.label(
                        "Studio copies everything first, and you can go on working. Then it starts \
                         over with the library in its new place. The one that's here now stays \
                         until you delete it.",
                    );
                    "Move it"
                }
                Asking::Before(folder) => {
                    ui.strong("Delete the library from before it moved?");
                    ui.label(format!(
                        "It's in {}. Your library isn't there any more, and nothing uses this one. \
                         There's no way back.",
                        folder.display()
                    ));
                    "Delete it for good"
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
            (Some(true), Asking::OldWork(_)) => {
                self.start(engine, "Deleting old files…", |store, _, _| {
                    let gone = delete_old_work(store, &days_ago(OLD_WORK))?;
                    Ok(format!("That made {} of room.", file_size(gone.bytes)))
                });
            }
            (Some(true), Asking::Move(to)) => {
                self.moving = Moving::Copying(to.clone());
                self.start(
                    engine,
                    "Copying your library…",
                    move |store, steps, check| {
                        let progress = |done, all| steps.set(done, all);
                        store.copy_files(&to, &progress, check)?;
                        Ok("Everything is copied.".to_owned())
                    },
                );
            }
            (Some(true), Asking::Before(folder)) => {
                self.start(engine, "Deleting the old library…", move |_, _, _| {
                    delete_library(&folder)?;
                    Ok("The old library is gone.".to_owned())
                });
            }
            (None, asking) if !shown.should_close() => self.asking = Some(asking),
            _ => {}
        }
    }
}
