//! The desktop window. Product rules belong in crates that don't depend on this one,
//! so they can be reused without a window.

mod arrival;
mod backups;
mod closing;
mod commands;
mod compare;
mod discover;
mod engine;
mod exports;
mod filament;
mod history;
mod imports;
mod inbox;
mod layers;
mod library;
mod news;
mod print;
mod printed;
mod printers;
mod project;
mod reach;
mod settings;
mod shapes;
mod slices;
mod text;
mod theme;
mod view;
mod watching;

pub use engine::{Engine, Slicer, Wake};
pub use inbox::Inbox;
pub use reach::{LookAt, Reach};

use arrival::{Arrival, Next};
use backups::Backups;
use closing::{Closing, Work, show_window};
use commands::{Answer, Command, Palette, with_keys};
use compare::ComparePage;
use discover::DiscoverPage;
use eframe::egui::{self, CentralPanel, Frame, Margin, Panel, RichText, ScrollArea};
use eframe::{CreationContext, egui_wgpu::RenderState};
use filament::FilamentPage;
use history::HistoryPage;
use inbox::{Target, dropped, is_backup, show_target};
use layers::LayersPage;
use news::{Message, News, wants_news};
use print::{Done, PrintDialog};
use printed::PrintedDialog;
use printers::PrintersPage;
use project::ProjectPage;
use settings::SettingsPage;
use std::{
    mem,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use studio_core::{Error, JobId, ProjectId, RecordId, finish_move};
use studio_ops::{Place, Places};
use studio_printer::View;
use watching::Watching;

pub const TITLE: &str = "Vocs 3D Studio";
/// Longer than any question to a service takes.
const PATIENCE: Duration = Duration::from_secs(60);

/// A kind of file to ask the user for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choose {
    Model,
    Picture,
    /// Something that's already sliced.
    PrintFile,
    /// A copy of a whole library.
    Backup,
    /// A folder. This is what the system's window should say.
    Folder(&'static str),
    /// Where to save something. `name` is only a suggestion.
    Save {
        name: String,
        ending: &'static str,
    },
}

/// Asks the user for a file.
pub type ChooseFile = Box<dyn FnMut(Choose) -> Option<PathBuf>>;

/// Shows a message where the user sees it in any program: what it's about, and one line more.
pub type Tell = Box<dyn FnMut(&str, &str)>;

/// What the app needs from the system. Tests put their own in its place.
pub struct Outside {
    pub choose_file: ChooseFile,
    pub tell: Tell,
    pub inbox: Inbox,
}

/// Opens the library in this folder. That happens again after another one took its place, or after
/// it moved.
pub type OpenLibrary = Box<dyn FnMut(&Path) -> Result<Engine, Error>>;

/// What a screen wants the window to do next.
enum Go {
    /// Closes the library and opens it again. Another one may be in its place then.
    StartOver,
    /// The same, and it moves to this folder in between.
    Move(PathBuf),
    Library,
    /// The library, where it asks for the name of a new project.
    NewProject,
    /// The library, to type what to look for.
    FindInLibrary,
    Discover,
    Settings,
    History,
    /// The prints in the history.
    Prints,
    /// All printers, with this one in front.
    Printers(Option<RecordId>),
    /// Asks where to print what this job sliced. The last part is the print that it repeats.
    Print(JobId, Option<RecordId>),
    /// The spools, and what prints took from them.
    Filament,
    /// Asks from which spool this slice was printed without Studio. Without one, it asks which slice
    /// a print was. That's the last part, with when it ended.
    Printed(Option<JobId>, Option<(RecordId, f64)>),
    Project(ProjectId),
    /// A plate of a project, with its slicing card open.
    Slicing(ProjectId, String),
    /// What this job sliced, layer by layer.
    Layers(JobId),
    /// Two versions of a project next to each other, the earlier one first.
    Compare(ProjectId, [i64; 2]),
    /// To the page before the layers, or before that.
    Back,
}

enum Page {
    Library,
    Discover(Box<DiscoverPage>),
    Settings(Box<SettingsPage>),
    History(Box<HistoryPage>),
    Printers(Box<PrintersPage>),
    Filament(Box<FilamentPage>),
    Project(Box<ProjectPage>),
    Layers(Box<LayersPage>),
    Compare(Box<ComparePage>),
}

/// What draws the window, such as `NVIDIA GeForce RTX 3060, Vulkan, NVIDIA 581.29`.
fn describe(graphics: Option<&RenderState>) -> String {
    let Some(graphics) = graphics else {
        return "none".to_owned();
    };
    let info = graphics.adapter.get_info();
    let parts = [
        info.name,
        format!("{:?}", info.backend),
        info.driver,
        info.driver_info,
    ];
    let parts = parts.into_iter().filter(|part| !part.trim().is_empty());
    parts.collect::<Vec<_>>().join(", ")
}

/// What the search and the keys can do, whatever page is open.
enum Do {
    Go(Go),
    Import,
    Search,
    /// On the page of the open project.
    Project(project::Do),
}

/// What can be done on every page.
fn everywhere() -> Vec<Command<Do>> {
    let mut all = Vec::new();
    for (name, keys, to) in [
        ("Library", commands::LIBRARY, Go::Library),
        ("Find a model", commands::DISCOVER, Go::Discover),
        ("History", commands::HISTORY, Go::History),
        ("Prints in the history", commands::NONE, Go::Prints),
        ("Printers", commands::PRINTERS, Go::Printers(None)),
        ("Filament", commands::FILAMENT, Go::Filament),
        ("Settings", commands::SETTINGS, Go::Settings),
    ] {
        all.push(Command::new(name, keys, Do::Go(to)));
    }
    // A project has these keys too, and is asked first.
    all.push(Command::new("Import model", commands::IMPORT, Do::Import));
    let new = Do::Go(Go::NewProject);
    all.push(Command::new("New project", commands::NEW, new));
    let find = Do::Go(Go::FindInLibrary);
    all.push(Command::new("Search the library", commands::FIND, find));
    all
}

/// The search, and what it can find besides what's always there.
struct Searching {
    palette: Palette,
    /// Everything in the library.
    projects: Vec<(ProjectId, String)>,
}

/// What the user wanted when a page asked whether unsaved work may be lost.
enum Leaving {
    Page(Go),
    Window,
}

pub struct StudioApp {
    /// Or why the library couldn't be opened.
    engine: Result<Engine, String>,
    places: Places,
    open: OpenLibrary,
    /// There's no library yet, or it isn't there.
    arrival: Option<Arrival>,
    /// Where the library goes before it's opened again.
    moving: Option<PathBuf>,
    /// Since when it has been waiting to open the library again.
    waiting: Option<Instant>,
    outside: Outside,
    news: News,
    library: library::LibraryPage,
    imports: imports::Imports,
    exports: exports::Exports,
    slices: slices::Slices,
    backups: Backups,
    watching: Watching,
    page: Page,
    /// The page that the layers were opened from. It stays the way it was.
    before: Option<Page>,
    /// Asks where to print something, over whatever page is open.
    print: Option<PrintDialog>,
    printed: Option<PrintedDialog>,
    searching: Option<Searching>,
    /// For the line about printers in the sidebar, and which news it's from.
    printers: Vec<View>,
    printers_made: Option<(u64, f64)>,
    leaving: Option<Leaving>,
    closing: Closing,
    /// Closing the window would ask something. The system wants to know that before it can.
    asks: Arc<AtomicBool>,
    /// Which news the engine's part of that is from, and what it was.
    busy: (u64, bool),
    problems: Vec<String>,
    /// For drawing in 3D. Some computers can't.
    graphics: Option<RenderState>,
}

impl StudioApp {
    pub fn new(
        context: &CreationContext<'_>,
        places: Places,
        open: OpenLibrary,
        outside: Outside,
    ) -> Self {
        theme::apply(&context.egui_ctx);
        outside.inbox.wake(&context.egui_ctx);
        let mut app = Self {
            engine: Err(String::new()),
            places,
            open,
            arrival: None,
            moving: None,
            waiting: None,
            outside,
            news: News::default(),
            library: library::LibraryPage::default(),
            imports: imports::Imports::default(),
            exports: exports::Exports::default(),
            slices: slices::Slices::default(),
            backups: Backups::default(),
            watching: Watching::default(),
            page: Page::Library,
            before: None,
            print: None,
            printed: None,
            searching: None,
            printers: Vec::new(),
            printers_made: None,
            leaving: None,
            closing: Closing::No,
            asks: Arc::default(),
            busy: (0, false),
            problems: Vec::new(),
            graphics: context.wgpu_render_state.clone(),
        };
        app.open_library();
        app
    }

    /// Opens the library, if it's where it should be.
    fn open_library(&mut self) {
        let opened = self.try_to_open();
        self.engine = opened.map_err(|error| error.to_string());
    }

    fn try_to_open(&mut self) -> Result<Engine, Error> {
        self.arrival = None;
        let folder = match self.places.look() {
            Place::There(folder) => folder,
            Place::New(folder) => {
                self.arrival = Some(Arrival::new(folder));
                return Err(Error::NotFound("library"));
            }
            Place::Gone(folder) => {
                self.arrival = Some(Arrival::gone(folder));
                return Err(Error::NotFound("library"));
            }
        };
        let Some(to) = self.moving.clone() else {
            return (self.open)(&folder);
        };
        let moved = finish_move(&folder, &to).and_then(|()| self.places.choose(&to));
        let now = match moved {
            // Something still uses it. See `open_again`.
            Err(Error::InUse) => return Err(Error::InUse),
            Err(error) => {
                let text = format!("The library stays where it was. {error}");
                self.problems.push(text);
                folder
            }
            Ok(()) => to,
        };
        self.moving = None;
        (self.open)(&now)
    }

    /// What the user said about where the library is.
    fn arrive(&mut self, next: Next) {
        match next {
            Next::Again => self.open_library(),
            Next::Use(folder) => {
                let opened = (self.open)(&folder);
                let opened = opened.and_then(|engine| {
                    self.places.choose(&folder)?;
                    Ok(engine)
                });
                match (opened, &mut self.arrival) {
                    (Ok(engine), arrival) => (self.engine, *arrival) = (Ok(engine), None),
                    (Err(error), Some(arrival)) => arrival.fail(&error),
                    (Err(error), None) => self.engine = Err(error.to_string()),
                }
            }
        }
    }

    /// Whether the open page can close without losing work. If not, it asks the user about that.
    fn may_leave(&mut self) -> bool {
        match &mut self.page {
            Page::Project(project) => project.may_leave(),
            _ => true,
        }
    }

    /// Takes files from outside, once there's a library.
    fn take_opened(&mut self, context: &egui::Context) {
        let Ok(engine) = &self.engine else { return };
        let Some(files) = self.outside.inbox.take() else {
            return;
        };
        show_window(context);
        if !matches!(self.closing, Closing::Now) {
            // The user goes on with Studio.
            self.closing = Closing::No;
        }
        for file in files {
            if is_backup(&file) {
                self.backups.offer(file);
            } else {
                self.imports.open(engine, file);
            }
        }
    }

    /// Says what's new, if the user is in another program and wants to hear about it.
    fn tell(&mut self, context: &egui::Context) {
        let Ok(engine) = &self.engine else { return };
        let news = self.news.look(engine);
        let away = context.input(|input| input.viewport().focused == Some(false));
        if news.is_empty() || !away || !wants_news(engine) {
            return;
        }
        for Message { title, text } in news {
            (self.outside.tell)(&title, &text);
        }
        let look = egui::UserAttentionType::Informational;
        context.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(look));
    }

    /// Where files would go that are dropped now.
    fn target(&self) -> Target {
        match &self.page {
            _ if self.print.is_some() || self.printed.is_some() => Target::Nowhere,
            Page::Project(project) => match project.takes_files() {
                Some((place, name)) => Target::Plate(place, name),
                None => Target::Nowhere,
            },
            _ => Target::Library,
        }
    }

    /// Whether closing the window would ask the user something. It changes while the app runs.
    pub fn asks(&self) -> Arc<AtomicBool> {
        self.asks.clone()
    }

    fn note_whether_it_asks(&mut self) {
        let unsaved = match &self.page {
            Page::Project(project) => project.has_unsaved(),
            _ => false,
        };
        if let Ok(engine) = &self.engine
            && self.busy.0 != engine.changes()
        {
            let going_on = engine.going_on().unwrap_or_default();
            self.busy = (engine.changes(), !going_on.is_empty());
        }
        let busy = self.busy.1
            || self.backups.going_on().is_some()
            || self.exports.going_on().next().is_some()
            || self.imports.going_on().next().is_some();
        let closing = matches!(self.closing, Closing::Now);
        self.asks
            .store(unsaved || busy && !closing, Ordering::Release);
    }

    /// How it's closing, and what's going on. `None` if there's no library.
    fn closing(&mut self) -> Option<(&mut Closing, Work<'_>)> {
        let work = Work {
            engine: self.engine.as_ref().ok()?,
            backups: &mut self.backups,
            exports: &mut self.exports,
            imports: &mut self.imports,
        };
        Some((&mut self.closing, work))
    }

    /// Whether the window can close without stopping anything. If not, it asks the user about that.
    fn may_stop(&mut self) -> bool {
        self.closing()
            .is_none_or(|(closing, work)| closing.may_close(work))
    }

    /// Everything here is about the library that was open until now, so nothing of it stays.
    fn start_over(&mut self) {
        self.page = Page::Library;
        (self.before, self.print, self.leaving) = (None, None, None);
        (self.searching, self.printed) = (None, None);
        self.news = News::default();
        self.library = library::LibraryPage::default();
        self.imports = imports::Imports::default();
        self.exports = exports::Exports::default();
        self.slices = slices::Slices::default();
        self.backups = Backups::default();
        self.watching = Watching::default();
        self.busy = (0, false);
        (self.printers, self.printers_made) = (Vec::new(), None);
        self.problems.clear();
        // The old one has to be closed first. The folder can only be open once.
        self.engine = Err(String::new());
        self.waiting = Some(Instant::now());
        self.open_again();
    }

    /// A question to a service can't be taken back, and until it's over the old library stays open.
    fn open_again(&mut self) {
        let patient = self.waiting.is_some_and(|since| since.elapsed() < PATIENCE);
        let opened = self.try_to_open();
        if patient && matches!(opened, Err(Error::InUse)) {
            return;
        }
        self.engine = opened.map_err(|error| error.to_string());
        self.waiting = None;
    }

    /// Everything that can be done now, also from the keyboard.
    fn commands(&self) -> Vec<Command<Do>> {
        let mut all = Vec::new();
        if let Page::Project(project) = &self.page {
            let here = project.commands().into_iter();
            all.extend(here.map(|command| command.map(Do::Project)));
        }
        all.extend(everywhere());
        all
    }

    /// Does what the user picked in the search or pressed a key for. Says where that leads.
    fn perform(&mut self, what: Do) -> Option<Go> {
        let Ok(engine) = &self.engine else {
            return None;
        };
        match what {
            Do::Go(to) => return Some(to),
            Do::Project(what) => {
                if let Page::Project(project) = &mut self.page {
                    project.do_next(what);
                }
            }
            Do::Import => {
                let choose = &mut self.outside.choose_file;
                self.imports.choose(engine, choose, None, None);
            }
            Do::Search => {
                let projects = engine.store.projects().unwrap_or_default().into_iter();
                let projects = projects.filter(|project| project.binned_at.is_none());
                self.searching = Some(Searching {
                    palette: Palette::default(),
                    projects: projects.map(|p| (p.id, p.title)).collect(),
                });
            }
        }
        None
    }

    /// Shows the search if it's open, and otherwise listens to the keys.
    fn listen(&mut self, context: &egui::Context) -> Option<Go> {
        let Some(mut searching) = self.searching.take() else {
            let asking = context.memory(|memory| memory.top_modal_layer().is_some());
            // The project's own keys only count on its page, and it looks at them itself.
            let all = || {
                let mut all = everywhere();
                all.push(Command::new("Search", commands::SEARCH, Do::Search));
                all
            };
            let what = (!asking).then(|| commands::pressed(context, all)).flatten();
            return what.and_then(|what| self.perform(what));
        };
        let mut all = self.commands();
        // Otherwise a large library would be all there is to see.
        if !searching.palette.words.trim().is_empty() {
            let projects = searching.projects.iter();
            all.extend(projects.map(|(id, title)| {
                let open = Do::Go(Go::Project(*id));
                Command::new(format!("Open {title}"), commands::NONE, open)
            }));
        }
        match searching.palette.show(context, all) {
            Answer::Open => self.searching = Some(searching),
            Answer::Closed => {}
            Answer::Chosen(what) => {
                context.request_repaint();
                return self.perform(what);
            }
        }
        None
    }

    fn go(&mut self, to: Go) {
        self.imports.stop_following();
        let new = |id| Box::new(ProjectPage::new(id, self.graphics.clone()));
        let page = match to {
            Go::StartOver => {
                self.start_over();
                return;
            }
            Go::Move(to) => {
                self.moving = Some(to);
                self.start_over();
                return;
            }
            Go::Library | Go::NewProject | Go::FindInLibrary => {
                self.library.close_bin();
                // Not before this: the user may have stayed where they were.
                match to {
                    Go::NewProject => self.library.ask_for_new(),
                    Go::FindInLibrary => self.library.focus_search(),
                    _ => {}
                }
                Page::Library
            }
            Go::Discover => Page::Discover(Box::default()),
            Go::Settings => {
                let graphics = describe(self.graphics.as_ref());
                Page::Settings(Box::new(SettingsPage::new(graphics)))
            }
            Go::History => Page::History(Box::default()),
            Go::Prints => Page::History(Box::new(HistoryPage::prints())),
            Go::Printers(chosen) => Page::Printers(Box::new(PrintersPage::new(chosen))),
            // These open over the page. See `ui`.
            Go::Print(..) | Go::Printed(..) => return,
            Go::Filament => Page::Filament(Box::default()),
            Go::Project(id) => Page::Project(new(id)),
            Go::Slicing(id, plate) => {
                let mut page = match mem::replace(&mut self.page, Page::Library) {
                    Page::Project(page) if page.id == id => page,
                    _ => new(id),
                };
                page.show_slicing(&plate);
                Page::Project(page)
            }
            Go::Compare(id, versions) => {
                let page = ComparePage::new(id, versions, self.graphics.clone());
                let page = Page::Compare(Box::new(page));
                self.before = Some(mem::replace(&mut self.page, page));
                return;
            }
            Go::Layers(job) => {
                let page = LayersPage::new(job, self.graphics.clone());
                let page = Page::Layers(Box::new(page));
                let before = mem::replace(&mut self.page, page);
                self.before = Some(before);
                return;
            }
            Go::Back => self.before.take().unwrap_or(Page::Library),
        };
        (self.page, self.before) = (page, None);
    }
}

impl eframe::App for StudioApp {
    /// Unlike `ui`, this also runs while the window is minimized.
    fn logic(&mut self, context: &egui::Context, _: &mut eframe::Frame) {
        let (closing, minimized) = context.input(|input| {
            let window = input.viewport();
            (window.close_requested(), window.minimized == Some(true))
        });
        if closing {
            if !self.may_leave() {
                self.leaving = Some(Leaving::Window);
                self.closing = Closing::No;
            } else if self.may_stop() {
                return;
            }
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if minimized {
                // Nobody would see the question.
                show_window(context);
            }
            context.request_repaint();
        } else if let Some((closing, work)) = self.closing() {
            closing.go_on(context, work);
        }
        self.take_opened(context);
        self.tell(context);
        if let (Ok(engine), Closing::No) = (&self.engine, &self.closing) {
            self.backups.make_if_due(context, engine);
            self.watching.look(context, engine);
        }
        self.note_whether_it_asks();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let dropped = dropped(ui.ctx());
        if self.engine.is_err() && !dropped.is_empty() {
            // They wait until there's a library.
            self.outside.inbox.add(dropped.clone());
        }
        if self.waiting.is_some() {
            self.open_again();
        }
        if self.waiting.is_some() {
            CentralPanel::default().show(ui, |ui| {
                ui.heading("Studio is opening your library…");
                ui.weak("Something that was sent before has to come back first. That can take a minute.");
            });
            ui.ctx().request_repaint_after(Duration::from_millis(250));
            return;
        }
        if let Some(arrival) = &mut self.arrival {
            if let Some(next) = arrival.show(ui, &mut self.outside.choose_file) {
                self.arrive(next);
                ui.ctx().request_repaint();
            }
            return;
        }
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
        let target = self.target();
        show_target(ui.ctx(), &target);
        for file in dropped {
            match &target {
                Target::Nowhere => {}
                _ if is_backup(&file) => self.backups.offer(file),
                Target::Library => self.imports.take(engine, file, None, None, false),
                Target::Plate(place, _) => {
                    let place = Some(place.clone());
                    self.imports.take(engine, file, place, None, false);
                }
            }
        }

        let (mut go, mut search_now) = (None, false);
        let side = Frame::new()
            .fill(theme::SIDEBAR)
            .inner_margin(Margin::symmetric(14, 20));
        Panel::left("sections")
            .resizable(false)
            .exact_size(184.0)
            .frame(side)
            .show(ui, |ui| {
                ui.label(RichText::new(TITLE).strong().size(17.0));
                ui.add_space(10.0);
                let wide = egui::Layout::top_down_justified(egui::Align::Min);
                ui.with_layout(wide, |ui| {
                    let search = egui::Button::new("Search…");
                    let search = with_keys(ui, search, "Search…", commands::SEARCH);
                    let about = "Find anything you can do here, and every project";
                    if search.on_hover_text(about).clicked() {
                        search_now = true;
                    }
                    ui.add_space(6.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let here = matches!(self.page, Page::Library);
                    if ui.selectable_label(here, "Library").clicked() {
                        go = Some(Go::Library);
                    }
                    let here = matches!(self.page, Page::Discover(_));
                    if ui.selectable_label(here, "Find a model").clicked() {
                        go = Some(Go::Discover);
                    }
                    let here = matches!(self.page, Page::History(_));
                    if ui.selectable_label(here, "History").clicked() {
                        go = Some(Go::History);
                    }
                    let here = matches!(self.page, Page::Printers(_));
                    if ui.selectable_label(here, "Printers").clicked() {
                        go = Some(Go::Printers(None));
                    }
                    printers::refresh(ui, engine, &mut self.printers, &mut self.printers_made);
                    printers::show_news(ui, &self.printers);
                    let here = matches!(self.page, Page::Filament(_));
                    if ui.selectable_label(here, "Filament").clicked() {
                        go = Some(Go::Filament);
                    }
                    let here = matches!(self.page, Page::Settings(_));
                    if ui.selectable_label(here, "Settings").clicked() {
                        go = Some(Go::Settings);
                    }
                });
                ui.add_space(12.0);
                let project = match &self.page {
                    Page::Project(project) => Some(project),
                    _ => None,
                };
                let here = project.map(|project| project.id);
                let busy = project.is_some_and(|project| project.is_busy());
                let free = !busy && self.print.is_none() && self.printed.is_none();
                let slicing = project.and_then(|project| project.slicing());
                let (imports, exports) = (&mut self.imports, &mut self.exports);
                let (slices, backups) = (&mut self.slices, &mut self.backups);
                let news = ScrollArea::vertical().max_height(ui.available_height() - 70.0);
                let closing = &mut self.closing;
                let next = news.show(ui, |ui| {
                    closing.show(ui);
                    let over = backups.show(ui, engine);
                    exports.show(ui);
                    let slice = slices.show(ui, engine, slicing);
                    imports.show(ui, engine, here, free).or(slice).or(over)
                });
                go = next.inner.or(go.take());
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.small(RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION"))).weak());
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
            let (imports, choose) = (&mut self.imports, &mut self.outside.choose_file);
            let tell = &mut self.outside.tell;
            let exports = &mut self.exports;
            let next = match &mut self.page {
                // Turning the wheel over the 3D view zooms, so these pages don't scroll.
                Page::Project(project) => project.show(ui, engine, imports, exports, choose),
                Page::Layers(layers) => layers.show(ui, engine, exports, choose),
                Page::Printers(printers) => printers.show(ui, engine),
                Page::Compare(compare) => compare.show(ui, engine),
                Page::Filament(filament) => {
                    let page = ScrollArea::vertical().auto_shrink(false);
                    page.show(ui, |ui| filament.show(ui, engine));
                    None
                }
                Page::Library => {
                    let library = &mut self.library;
                    let page = ScrollArea::vertical().auto_shrink(false);
                    page.show(ui, |ui| library.show(ui, engine, imports, choose))
                        .inner
                }
                Page::Discover(discover) => {
                    let page = ScrollArea::vertical().auto_shrink(false);
                    page.show(ui, |ui| discover.show(ui, engine, imports, exports, choose))
                        .inner
                }
                Page::Settings(settings) => {
                    let page = ScrollArea::vertical().auto_shrink(false);
                    let (backups, places) = (&mut self.backups, &self.places);
                    let watching = &mut self.watching;
                    page.show(ui, |ui| {
                        settings.show(ui, engine, places, (backups, watching), choose, tell);
                    });
                    None
                }
                Page::History(history) => {
                    let page = ScrollArea::vertical().auto_shrink(false);
                    page.show(ui, |ui| history.show(ui, engine, exports, choose))
                        .inner
                }
            };
            go = next.or(go.take());
        });
        if search_now {
            self.perform(Do::Search);
        }
        go = self.listen(ui.ctx()).or(go);
        let Ok(engine) = &self.engine else { return };
        if let Some(Go::Print(slice, again)) = go {
            self.print = Some(PrintDialog::new(engine, slice, again));
            go = None;
        }
        if let Some(Go::Printed(slice, print)) = go {
            self.printed = Some(PrintedDialog::new(engine, slice, print));
            go = None;
        }
        if self
            .printed
            .as_mut()
            .is_some_and(|open| open.show(ui, engine))
        {
            self.printed = None;
            ui.ctx().request_repaint();
        }
        match self.print.as_mut().and_then(|print| print.show(ui, engine)) {
            None => {}
            Some(done) => {
                self.print = None;
                go = match done {
                    Done::Closed => None,
                    Done::Queued(printer) => Some(Go::Printers(Some(printer))),
                    Done::AddPrinter => Some(Go::Printers(None)),
                };
                ui.ctx().request_repaint();
            }
        }
        if go.is_some() && !self.may_leave() {
            self.leaving = go.take().map(Leaving::Page);
            ui.ctx().request_repaint();
        }
        let project = match &mut self.page {
            Page::Project(project) => Some(project),
            _ => None,
        };
        match project.map(|project| project.answered()) {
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
        if let Some(to) = go {
            self.go(to);
        }
        if let Some((closing, work)) = self.closing() {
            closing.ask(ui.ctx(), work);
        }
    }
}
