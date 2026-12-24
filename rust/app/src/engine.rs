//! Slow work, kept off the window's thread: copying files in, and running jobs.

use crate::{
    reach::{LookAt, Reach},
    shapes::{Shapes, Wanted},
};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::File,
    io::{Cursor, Read},
    mem,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread::{self, JoinHandle},
};
use studio_core::{
    Amount, AssetId, Changes, Error, JobId, JobState, ProjectId, RecordId, RunningJob, Store,
};
use studio_edit::{Edit, Preview, Saved, record, suggest::TASK};
use studio_export::{Export, Exported, export, export_file};
use studio_import::{IMPORT, Place, import, import_request, queue_import, save_import};
use studio_inspect::{Exact, Report, Settings, exact, inspect_plate};
use studio_mesh::Unit;
use studio_ops::filament::print_ended;
use studio_ops::{
    Log, Seen, Watcher, count_old_work, delete_projects, open_project, report, save_project,
};
use studio_printer::{Printers, link::Picture, p2s::Certificate};
use studio_providers::{
    Connections, Search, Site,
    chat::{self, About, Trouble},
    made::Workshop,
    web::Web,
};
use studio_scene::{Object, Origin, Plate, Scene};
use studio_slicer::{
    SLICE, SliceRequest, find_slicer, queue_slice, save_slice, slice, slice_request,
};
use studio_worker::Worker;

/// Enough to notice every import that's waiting or has just ended.
pub const RECENT_JOBS: u32 = 100;
/// How the library calls sliced files from elsewhere.
pub const PRINT_FILE: &str = "print-file";

/// Asks the window to draw again. Called from other threads.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Where a file to bring in is.
enum Source {
    Path(PathBuf),
    /// In the library already, with this name.
    Kept(AssetId, String),
}

/// A file to bring in.
struct NewFile {
    source: Source,
    unit: Unit,
    into: Option<Place>,
    origin: Option<Origin>,
    ticket: Ticket,
}

/// Has the number of an import, once its file is in the library.
pub type Ticket = Arc<OnceLock<JobId>>;

pub struct Engine {
    pub store: Arc<Store>,
    pub printers: Arc<Printers>,
    /// The services on the web that the user turned on.
    pub connections: Arc<Connections>,
    /// Models that are made for credits.
    pub workshop: Arc<Workshop>,
    web: Arc<dyn Web>,
    look_at: LookAt,
    worker: Worker,
    shared: Arc<Shared>,
    /// `None` once it's closing.
    files: Option<Sender<NewFile>>,
    jobs: Option<Sender<()>>,
    slices: Option<Sender<()>>,
    slicer_folder: Arc<SlicerFolder>,
    /// The slicer, once somebody asked for it.
    slicer: Mutex<Option<Looking>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// The newest job from before the window opened, and the ones that hadn't ended yet.
    last_old_job: i64,
    unfinished: HashSet<JobId>,
}

struct Shared {
    wake: Wake,
    changes: AtomicU64,
    problems: Mutex<Vec<String>>,
    closing: AtomicBool,
    /// How often work in the background asked whether anybody still wants it.
    #[cfg(test)]
    asked: AtomicU64,
}

/// Where Bambu Studio is, if that isn't the usual place.
struct SlicerFolder {
    /// The user said it before Studio started. That comes first.
    given: Option<PathBuf>,
    chosen: Mutex<Option<PathBuf>>,
}

/// What it's called in the settings.
const SLICER_FOLDER: &str = "slicer.folder";

impl SlicerFolder {
    fn now(&self) -> Option<PathBuf> {
        let chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        self.given.clone().or_else(|| chosen.clone())
    }
}

/// See [`Engine::slicer_place`].
pub struct SlicerPlace {
    /// It can't be chosen here.
    pub fixed: bool,
    pub folder: Option<PathBuf>,
}

/// The slicer on this computer, or why there's none.
pub type Slicer = Result<Arc<studio_slicer::Engine>, String>;

enum Looking {
    Still(Working<studio_slicer::Engine>),
    Done(Slicer),
}

fn open_printers(
    store: &Arc<Store>,
    shared: &Arc<Shared>,
    reach: Reach,
) -> Result<Arc<Printers>, Error> {
    let Reach {
        connect,
        secrets,
        clock,
        ..
    } = reach;
    let shared = shared.clone();
    // Printers have news all the time, and most of it isn't saved. So this only draws again.
    let news = Arc::new(move || (shared.wake)());
    let ended = Arc::new(print_ended);
    let printers = Printers::open(store.clone(), secrets, connect, clock, news, ended)?;
    Ok(Arc::new(printers))
}

fn open_workshop(
    store: &Arc<Store>,
    shared: &Arc<Shared>,
    connections: &Arc<Connections>,
    reach: &Reach,
) -> Result<Arc<Workshop>, Error> {
    let workshop = Workshop::open(
        store.clone(),
        connections.clone(),
        reach.web.clone(),
        reach.clock.clone(),
        shared.wake.clone(),
    )?;
    Ok(Arc::new(workshop))
}

/// Runs waiting jobs of one kind, each time it's told that there may be some.
fn run_jobs<T: 'static>(
    store: &Arc<Store>,
    shared: &Arc<Shared>,
    kind: &'static str,
    news: Receiver<()>,
    work: impl Fn(&Store, &RunningJob<'_>) -> Result<T, Error> + Send + 'static,
    save: fn(&Changes<'_>, T) -> Result<Value, Error>,
) -> JoinHandle<()> {
    let (store, shared) = (store.clone(), shared.clone());
    thread::spawn(move || {
        for () in news {
            loop {
                let started = |job: &RunningJob<'_>| {
                    shared.changed();
                    work(&store, job)
                };
                match store.run_next_job(kind, started, save) {
                    Ok(Some(_)) => shared.changed(),
                    Ok(None) => break,
                    Err(error) => {
                        shared.problem(error.to_string());
                        break;
                    }
                }
            }
        }
    })
}

/// Something slow that's going on in the background.
pub struct Working<T> {
    answer: Receiver<Result<T, String>>,
    _wanted: Arc<()>,
}

impl<T> Working<T> {
    /// `None` until it's done.
    pub fn answer(&self) -> Option<Result<T, String>> {
        match self.answer.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(
                "Studio stopped working on this unexpectedly.".to_owned(),
            )),
        }
    }
}

/// Fails once nobody wants the answer any more.
type Check<'a> = &'a dyn Fn() -> Result<(), Error>;

impl Shared {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Release);
        (self.wake)();
    }

    fn problem(&self, text: String) {
        let mut problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        problems.push(text);
        drop(problems);
        self.changed();
    }
}

impl Engine {
    /// `slicer` is where Bambu Studio is, if that isn't the usual place.
    pub fn start(
        store: Store,
        worker: Worker,
        slicer: Option<PathBuf>,
        wake: Wake,
    ) -> Result<Self, Error> {
        // Read before any thread starts, so even an import that fails at once counts as new.
        let old = store.recent_jobs(RECENT_JOBS)?;
        let last_old_job = old.first().map_or(0, |job| job.id.0);
        let unfinished = old
            .iter()
            .filter(|job| matches!(job.state, JobState::Queued | JobState::Running))
            .map(|job| job.id)
            .collect();
        let chosen = store.setting(SLICER_FOLDER)?;
        let slicer_folder = Arc::new(SlicerFolder {
            given: slicer,
            chosen: Mutex::new(chosen),
        });
        let store = Arc::new(store);
        let shared = Arc::new(Shared {
            wake,
            changes: AtomicU64::new(1),
            problems: Mutex::default(),
            closing: AtomicBool::new(false),
            #[cfg(test)]
            asked: AtomicU64::new(0),
        });
        let (files, new_files) = channel::<NewFile>();
        let (jobs, new_jobs) = channel::<()>();
        let (slices, new_slices) = channel::<()>();
        // Jobs may be waiting from last time.
        let _ = jobs.send(());
        let _ = slices.send(());

        let copy = {
            let (store, shared, jobs) = (store.clone(), shared.clone(), jobs.clone());
            thread::spawn(move || {
                for new in new_files {
                    let NewFile {
                        source,
                        unit,
                        into,
                        origin,
                        ticket,
                    } = new;
                    let (name, file): (_, Result<Box<dyn Read>, Error>) = match source {
                        Source::Path(path) => {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            let file = File::open(&path).map_err(Error::from);
                            let file = file.map(|file| Box::new(file) as Box<dyn Read>);
                            (name.into_owned(), file)
                        }
                        Source::Kept(file, name) => {
                            let bytes = store.read_asset(file);
                            let file = bytes.map(|b| Box::new(Cursor::new(b)) as Box<dyn Read>);
                            (name, file)
                        }
                    };
                    let queued = file.and_then(|mut file| {
                        queue_import(&store, &mut *file, &name, unit, into, origin)
                    });
                    match queued {
                        Ok(job) => {
                            let _ = ticket.set(job);
                            shared.changed();
                            let _ = jobs.send(());
                        }
                        Err(error) => shared.problem(format!("{name}: {error}")),
                    }
                }
            })
        };
        let run = {
            let worker = worker.clone();
            let read = move |store: &Store, job: &RunningJob<'_>| import(store, job, &worker);
            run_jobs(&store, &shared, IMPORT, new_jobs, read, save_import)
        };
        let run_slices = {
            let (worker, folder) = (worker.clone(), slicer_folder.clone());
            let make = move |store: &Store, job: &RunningJob<'_>| {
                slice(store, job, &worker, folder.now().as_deref())
            };
            run_jobs(&store, &shared, SLICE, new_slices, make, save_slice)
        };
        let reach = Reach::real();
        let (look_at, web) = (reach.look_at.clone(), reach.web.clone());
        let connections = Connections::new(store.clone(), reach.secrets.clone());
        let connections = Arc::new(connections);
        let workshop = open_workshop(&store, &shared, &connections, &reach)?;
        let printers = open_printers(&store, &shared, reach)?;
        Ok(Self {
            store,
            printers,
            connections,
            workshop,
            web,
            look_at,
            worker,
            shared,
            files: Some(files),
            jobs: Some(jobs),
            slices: Some(slices),
            slicer_folder,
            slicer: Mutex::default(),
            threads: Mutex::new(vec![copy, run, run_slices]),
            last_old_job,
            unfinished,
        })
    }

    /// Runs no jobs by itself, now or later. The tests that do that themselves would get in its way.
    pub fn at_rest(mut self) -> Self {
        self.stop_threads();
        self
    }

    fn stop_threads(&mut self) {
        self.files = None;
        (self.jobs, self.slices) = (None, None);
        let threads = self.threads.get_mut();
        for thread in threads.unwrap_or_else(PoisonError::into_inner).drain(..) {
            let _ = thread.join();
        }
    }

    /// Whether the job is from this session, or was still going when it began.
    pub fn is_news(&self, job: JobId) -> bool {
        job.0 > self.last_old_job || self.unfinished.contains(&job)
    }

    /// What it's importing and slicing, in words, and what's waiting for that.
    pub fn going_on(&self) -> Result<Vec<String>, Error> {
        let mut all = Vec::new();
        for job in self.store.recent_jobs(RECENT_JOBS)? {
            if job.cancel_requested || !matches!(job.state, JobState::Queued | JobState::Running) {
                continue;
            }
            match &job.kind[..] {
                IMPORT => {
                    let request = import_request(&self.store, &job)?;
                    all.push(format!("Importing {}", request.file_name));
                }
                SLICE => all.push(format!("Slicing {}", slice_request(&job)?.name)),
                _ => {}
            }
        }
        // The oldest is the one that's going on.
        all.reverse();
        Ok(all)
    }

    /// How many of the last imports and slices went wrong.
    pub fn failures(&self) -> Result<usize, Error> {
        let jobs = self.store.recent_jobs(RECENT_JOBS)?;
        let failed = jobs.iter().filter(|job| job.state == JobState::Failed);
        Ok(failed.count())
    }

    /// Goes up whenever saved data may have changed, so the window knows to read it again.
    pub fn changes(&self) -> u64 {
        self.shared.changes.load(Ordering::Acquire)
    }

    /// Call this after saving something from the window.
    pub fn changed(&self) {
        self.shared.changed();
    }

    /// Copies a file into the library and reads it in the background. It becomes a new project
    /// unless it's meant for one. `origin` stays with it.
    pub fn import(
        &self,
        path: PathBuf,
        unit: Unit,
        into: Option<Place>,
        origin: Option<Origin>,
    ) -> Ticket {
        let ticket = Ticket::default();
        if let Some(files) = &self.files {
            // This fails only if the thread is gone, and that only happens while closing.
            let _ = files.send(NewFile {
                source: Source::Path(path),
                unit,
                into,
                origin,
                ticket: ticket.clone(),
            });
        }
        ticket
    }

    /// Makes a new project of a model that's in the library already.
    pub fn import_kept(&self, file: AssetId, name: String, origin: Origin) {
        if let Some(files) = &self.files {
            let _ = files.send(NewFile {
                source: Source::Kept(file, name),
                unit: Unit::Millimetre,
                into: None,
                origin: Some(origin),
                ticket: Ticket::default(),
            });
        }
    }

    /// Looks for models with these words, at these sites or at all of them.
    pub fn search(&self, words: &str, sites: &[Site]) -> Result<Search, Error> {
        let (connections, web) = (&self.connections, &self.web);
        Search::start(
            &self.store,
            connections,
            web,
            words,
            sites,
            &self.shared.wake,
        )
    }

    /// Saves an edit as a new version, but only if `expected` is still the latest one.
    pub fn save_edit(
        &self,
        project: ProjectId,
        expected: i64,
        edit: &Edit,
        scene: &Scene<i64>,
    ) -> Result<(), Error> {
        let scene = serde_json::to_value(scene)?;
        self.step(|changes| changes.revise(project, expected, &scene, &record(edit)))
    }

    /// Saves one change and tells the window about it.
    pub fn step<T>(
        &self,
        change: impl FnOnce(&Changes<'_>) -> Result<T, Error>,
    ) -> Result<(), Error> {
        self.store.save(change)?;
        self.shared.changed();
        Ok(())
    }

    /// The slicer. `None` while it's being looked for, which takes a moment.
    pub fn slicer(&self) -> Option<Slicer> {
        let mut slicer = self.slicer.lock().unwrap_or_else(PoisonError::into_inner);
        let looking = slicer.get_or_insert_with(|| {
            let folder = self.slicer_folder.now();
            Looking::Still(self.work(false, move |_, _| find_slicer(folder.as_deref())))
        });
        if let Looking::Still(work) = looking
            && let Some(answer) = work.answer()
        {
            *looking = Looking::Done(answer.map(Arc::new));
        }
        match looking {
            Looking::Still(_) => None,
            Looking::Done(found) => Some(found.clone()),
        }
    }

    /// For when the user has just installed it.
    pub fn look_for_slicer_again(&self) {
        *self.slicer.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Where it's looked for. Without a folder that's the usual place.
    pub fn slicer_place(&self) -> SlicerPlace {
        SlicerPlace {
            fixed: self.slicer_folder.given.is_some(),
            folder: self.slicer_folder.now(),
        }
    }

    /// Looks for it in this folder from now on, or in the usual place.
    pub fn choose_slicer_folder(&self, folder: Option<PathBuf>) -> Result<(), Error> {
        if folder
            .as_ref()
            .is_some_and(|folder| folder.to_str().is_none())
        {
            let text = "That folder has a name that Studio can't use.";
            return Err(Error::Invalid(text));
        }
        self.store
            .save(|changes| changes.save_setting(SLICER_FOLDER, &folder))?;
        let chosen = &self.slicer_folder.chosen;
        *chosen.lock().unwrap_or_else(PoisonError::into_inner) = folder;
        self.look_for_slicer_again();
        Ok(())
    }

    /// See [`studio_ops::report`]. `graphics` is what draws the window.
    pub fn report(&self, graphics: String) -> Working<String> {
        let (connections, folder) = (self.connections.clone(), self.slicer_folder.now());
        self.work(false, move |store, _| {
            let slicer = find_slicer(folder.as_deref()).ok();
            let seen = Seen {
                graphics,
                slicer: slicer.map(|slicer| slicer.version),
            };
            report(store, &connections, &Log::new(store.root()), &seen)
        })
    }

    /// Imports what's new in the folder that the user wants watched.
    pub fn take_new_files(&self, watcher: &Arc<Mutex<Watcher>>) -> Working<()> {
        let (watcher, shared, jobs) = (watcher.clone(), self.shared.clone(), self.jobs.clone());
        self.work(false, move |store, check| {
            let mut watcher = watcher.lock().unwrap_or_else(PoisonError::into_inner);
            let taken = watcher.take_new(store, check)?;
            if taken.files > 0 {
                shared.changed();
                // This fails only while closing. Then it runs next time.
                let _ = jobs.map(|jobs| jobs.send(()));
            }
            for refused in taken.refused {
                shared.problem(refused);
            }
            Ok(())
        })
    }

    /// Counts the stored files that nothing uses.
    pub fn count_unused(&self) -> Working<Amount> {
        self.work(false, |store, _| store.unused())
    }

    /// Counts what [`studio_ops::delete_old_work`] would delete.
    pub fn count_old_work(&self, before: String) -> Working<Amount> {
        self.work(false, move |store, _| count_old_work(store, &before))
    }

    /// Deletes projects that are in the bin, and says how much room that made. The user was sure
    /// about that, so it goes on even if nobody waits for the answer.
    pub fn delete_projects(&self, ids: Vec<ProjectId>) -> Working<Amount> {
        self.work(true, move |store, check| {
            let check = || match check() {
                Err(Error::Cancelled) => Ok(()),
                other => other,
            };
            delete_projects(store, &ids, &check)
        })
    }

    /// Deletes a print file that was kept.
    pub fn delete_print_file(&self, file: AssetId) -> Working<()> {
        self.work(true, move |store, _| {
            store.save(|changes| changes.delete_asset(file))?;
            store.delete_unused().map(drop)
        })
    }

    /// Uses this one without looking. The tests have one that isn't there.
    pub fn with_slicer(self, slicer: studio_slicer::Engine) -> Self {
        let found = Looking::Done(Ok(Arc::new(slicer)));
        *self.slicer.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
        self
    }

    /// Reaches everything outside this computer in another way. The tests have their own.
    pub fn with_reach(mut self, reach: Reach) -> Result<Self, Error> {
        self.printers.close();
        (self.look_at, self.web) = (reach.look_at.clone(), reach.web.clone());
        let connections = Connections::new(self.store.clone(), reach.secrets.clone());
        self.connections = Arc::new(connections);
        self.workshop.close();
        self.workshop = open_workshop(&self.store, &self.shared, &self.connections, &reach)?;
        self.printers = open_printers(&self.store, &self.shared, reach)?;
        Ok(self)
    }

    /// Looks which certificate the printer at this address has. Nothing secret is sent.
    pub fn look_at(&self, host: &str) -> Working<Certificate> {
        let (look, host) = (self.look_at.clone(), host.trim().to_lowercase());
        self.work(false, move |_, _| {
            look(&host).map_err(|trouble| Error::Job(trouble.to_string()))
        })
    }

    /// What a printer's camera sees. The answer is `None` if there's no picture.
    pub fn picture(&self, printer: RecordId) -> Working<Option<Picture>> {
        let printers = self.printers.clone();
        self.work(false, move |_, _| Ok(printers.picture(printer)))
    }

    /// Slices a plate in the background, once it's its turn.
    pub fn slice(&self, request: &SliceRequest) -> Result<(), Error> {
        queue_slice(&self.store, request)?;
        self.shared.changed();
        if let Some(slices) = &self.slices {
            // This fails only while closing. Then it runs next time.
            let _ = slices.send(());
        }
        Ok(())
    }

    /// Copies a print file into the library. It's kept even if nobody waits for the answer.
    pub fn keep_print_file(&self, path: PathBuf) -> Working<()> {
        self.work(true, move |store, _| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let staged = store.stage(&mut File::open(&path)?, &name, PRINT_FILE)?;
            store.save(|changes| changes.add_asset(&staged))?;
            Ok(())
        })
    }

    /// Saves a project with all its versions, to open it on another computer.
    pub fn save_project(&self, id: ProjectId, path: PathBuf) -> Working<Exported> {
        self.work(false, move |store, check| {
            save_project(store, id, &path, check)?;
            Ok(Exported { notes: Vec::new() })
        })
    }

    /// Adds a project from such a file to the library. Dropping the answer stops it.
    pub fn open_project(&self, path: PathBuf) -> Working<ProjectId> {
        self.work(true, move |store, check| open_project(store, &path, check))
    }

    /// Saves a file from the library for other programs.
    pub fn export_file(&self, file: AssetId, path: PathBuf) -> Working<Exported> {
        self.work(false, move |store, check| {
            export_file(store, file, &path, check)
        })
    }

    pub fn cancel(&self, job: JobId) {
        match self.store.cancel_job(job) {
            Ok(_) => self.shared.changed(),
            Err(error) => self.shared.problem(error.to_string()),
        }
    }

    /// Reads shapes and pictures. Dropping the answer stops the reading.
    pub fn load_shapes(&self, wanted: Wanted) -> Working<Shapes> {
        self.work(false, move |store, check| {
            Shapes::read(store, &wanted, check)
        })
    }

    /// Tries out an edit that changes shapes. Dropping the answer stops it.
    pub fn preview(&self, scene: Scene<i64>, edit: Edit) -> Working<Preview> {
        let worker = self.worker.clone();
        self.work(false, move |store, check| {
            Preview::make(store, &worker, scene, edit, check)
        })
    }

    /// Saves what was tried out, if `expected` is still the latest version. It's saved even if
    /// the answer is dropped.
    pub fn save_preview(
        &self,
        project: ProjectId,
        expected: i64,
        preview: Arc<Preview>,
    ) -> Working<Saved> {
        self.work(true, move |store, _| preview.save(store, project, expected))
    }

    /// Looks for things on a plate that often go wrong. Dropping the answer stops it.
    pub fn inspect(&self, scene: Scene<i64>, plate: Plate, settings: Settings) -> Working<Report> {
        let worker = self.worker.clone();
        self.work(false, move |store, check| {
            inspect_plate(store, &worker, &scene, &plate, settings, check)
        })
    }

    /// Measures a part that has an exact shape, and the side that this triangle is on. Dropping the
    /// answer stops it.
    pub fn measure(&self, object: Object<i64>, triangle: [[f64; 3]; 3]) -> Working<Exact> {
        let worker = self.worker.clone();
        self.work(false, move |store, check| {
            exact(store, &worker, &object, triangle, check)
        })
    }

    /// Writes a file for other programs. Dropping the answer stops it, and then there's no file.
    pub fn export(&self, scene: Scene<i64>, what: Export, path: PathBuf) -> Working<Exported> {
        let worker = self.worker.clone();
        self.work(false, move |store, check| {
            export(store, &worker, scene, what, &path, check)
        })
    }

    /// Asks the language model for a change, once. `version` is the connection that the user agreed
    /// to.
    pub fn suggest(&self, about: About, version: String, question: Value) -> Working<Value> {
        let (connections, web) = (self.connections.clone(), self.web.clone());
        let (working, _) = self.start_work(true, move |store, _| {
            let answer = chat::suggest(
                store,
                &connections,
                &*web,
                &version,
                &about,
                TASK,
                &question,
            );
            answer.map_err(|trouble| Error::Job(trouble.to_string()))
        });
        working
    }

    /// Looks whether the language model can be asked. If there's no model with that name, the
    /// answer has the names of those that are there.
    pub fn try_chat(&self) -> Working<Option<Vec<String>>> {
        let (connections, web) = (self.connections.clone(), self.web.clone());
        let (working, _) = self.start_work(false, move |_, _| {
            match chat::try_out(&connections, &*web) {
                Ok(()) => Ok(None),
                Err(Trouble::NoModel(names)) => Ok(Some(names)),
                Err(trouble) => Err(Error::Job(trouble.to_string())),
            }
        });
        working
    }

    /// `saves` tells the window to read the library again afterwards.
    pub fn work<T: Send + 'static>(
        &self,
        saves: bool,
        task: impl FnOnce(&Store, Check<'_>) -> Result<T, Error> + Send + 'static,
    ) -> Working<T> {
        let (working, thread) = self.start_work(saves, task);
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        threads.retain(|thread| !thread.is_finished());
        threads.push(thread);
        working
    }

    /// The same, but closing the window doesn't wait for it unless somebody keeps the handle. That's
    /// for questions to the web, which can't be stopped.
    fn start_work<T: Send + 'static>(
        &self,
        saves: bool,
        task: impl FnOnce(&Store, Check<'_>) -> Result<T, Error> + Send + 'static,
    ) -> (Working<T>, JoinHandle<()>) {
        let (send, answer) = channel();
        let wanted = Arc::new(());
        let still_wanted = Arc::downgrade(&wanted);
        let (store, shared) = (self.store.clone(), self.shared.clone());
        let thread = thread::spawn(move || {
            let check = || {
                #[cfg(test)]
                shared.asked.fetch_add(1, Ordering::Relaxed);
                if shared.closing.load(Ordering::Acquire) {
                    Err(Error::Closing)
                } else if still_wanted.strong_count() == 0 {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            };
            let done = task(&store, &check).map_err(|error| error.to_string());
            // Nobody is waiting if the user has moved on.
            let _ = send.send(done);
            if saves {
                shared.changed();
            } else {
                (shared.wake)();
            }
        });
        let working = Working {
            answer,
            _wanted: wanted,
        };
        (working, thread)
    }

    /// Problems since the last call that aren't recorded with a job.
    pub fn take_problems(&self) -> Vec<String> {
        let problems = &self.shared.problems;
        mem::take(&mut problems.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Engine {
    /// Stops the work, so the data folder is free as soon as the window closes.
    fn drop(&mut self) {
        self.store.close_jobs();
        self.shared.closing.store(true, Ordering::Release);
        self.printers.close();
        self.workshop.close();
        self.stop_threads();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, time::Duration};
    use studio_reference::repository;
    use studio_scene::FileKind;

    #[test]
    fn projects_are_deleted_even_if_nobody_waits_for_it() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let scene = serde_json::to_value(Scene::<i64>::blank()).unwrap();
        let add = |changes: &Changes<'_>| changes.create_project("Lamp", &scene, &Value::Null);
        let [gone, other] = [0; 2].map(|_| store.save(add).unwrap());
        store.save(|changes| changes.put_in_bin(gone)).unwrap();
        let worker = Worker::this_program().unwrap();
        let engine = Engine::start(store, worker, None, Arc::new(|| {}));
        let engine = engine.unwrap();
        // The user is on another page right away.
        drop(engine.delete_projects(vec![gone]));
        let started = std::time::Instant::now();
        while engine.store.project(gone).is_ok() {
            assert!(started.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(5));
        }
        engine.store.project(other).unwrap();
    }

    #[test]
    fn reading_stops_when_nobody_wants_the_shapes_any_more() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let cube = repository().join("rust/reference/inputs/cube-binary.stl");
        let staged = store.stage(&mut File::open(cube).unwrap(), "cube.stl", "mesh");
        let staged = staged.unwrap();
        const FILES: usize = 20;
        let add = |changes: &Changes<'_>| -> Result<Wanted, Error> {
            let add = |_| Ok((changes.add_asset(&staged)?.0, FileKind::Mesh));
            (0..FILES).map(add).collect()
        };
        let files = store.save(add).unwrap();
        // It asks before each file, so it stops at the next one.
        let asked = Cell::new(0);
        let check = || {
            asked.set(asked.get() + 1);
            match asked.get() {
                1..4 => Ok(()),
                _ => Err(Error::Cancelled),
            }
        };
        assert!(matches!(
            Shapes::read(&store, &files, &check),
            Err(Error::Cancelled)
        ));
        assert_eq!(asked.get(), 4);

        let worker = Worker::this_program().unwrap();
        let engine = Engine::start(store, worker, None, Arc::new(|| {}));
        let engine = engine.unwrap();
        // The answer to that question changes as soon as nobody waits.
        let (tell, told) = channel();
        let working = engine.work(false, move |_, check| {
            tell.send(check().is_ok()).unwrap();
            while check().is_ok() {
                thread::yield_now();
            }
            tell.send(false).unwrap();
            Ok(())
        });
        let long = Duration::from_secs(20);
        assert_eq!(told.recv_timeout(long), Ok(true));
        drop(working);
        assert_eq!(told.recv_timeout(long), Ok(false));

        let wait = |loading: &Working<Shapes>| {
            loop {
                if let Some(answer) = loading.answer() {
                    break answer;
                }
                thread::yield_now();
            }
        };
        // And that's the question that's asked before each file.
        let before = engine.shared.asked.load(Ordering::Relaxed);
        let meshes = wait(&engine.load_shapes(files.clone())).unwrap().meshes;
        assert_eq!(meshes.len(), FILES);
        let asked = engine.shared.asked.load(Ordering::Relaxed) - before;
        assert!(asked >= FILES as u64, "{asked}");
        assert_eq!(meshes[&files.first().unwrap().0].triangles().len(), 12);
        let missing = Wanted::from([(9999, FileKind::Mesh)]);
        let error = wait(&engine.load_shapes(missing)).err().unwrap();
        assert!(error.contains("wasn't found"), "{error}");
    }
}
