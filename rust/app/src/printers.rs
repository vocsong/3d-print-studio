//! The printers: what they're doing, what's waiting for them, and what they printed.

mod care;
mod connection;
mod spools;
mod start;
pub mod words;

use crate::{
    Go,
    engine::{Engine, Working},
    filament::{Known, SpoolForm},
    text::{count, plain},
    theme::{self, field, main_button, named_button},
};
use connection::Connection;
use eframe::egui::{
    Align, Checkbox, ColorImage, Id, Label, Layout, Modal, ProgressBar, RichText, ScrollArea,
    TextureHandle, TextureOptions, Ui, vec2,
};
use spools::InPerson;
use start::Start;
use std::time::Duration;
use studio_core::{JobId, Record, RecordId};
use studio_printer::{
    Obstacle, View,
    link::{Action, Contact, Doing, Look, Picture, Place},
    records::{Kind, PrintRecord, Seen, Stage, Verdict},
};
use words::{colour_of, swatch};

const SIDE: f32 = 304.0;
/// How many old prints to show here. History has all of them.
const PAST: usize = 8;

#[derive(Default)]
pub struct PrintersPage {
    chosen: Option<RecordId>,
    views: Vec<View>,
    /// Which news the views are from, and when they were made.
    made: Option<(u64, f64)>,
    dialog: Option<Dialog>,
    /// The user says that they looked at the printer.
    looked: bool,
    camera: Camera,
    /// The user's spools, and one that's being added.
    filament: Known,
    spool: Option<SpoolForm>,
    problem: Option<String>,
}

#[derive(Default)]
struct Camera {
    asked: Option<(RecordId, Working<Option<Picture>>)>,
    shown: Option<(RecordId, TextureHandle)>,
    nothing: bool,
}

enum Dialog {
    Add {
        real: bool,
        name: String,
        serial: String,
        connection: Connection,
        problem: Option<String>,
    },
    Connection {
        connection: Connection,
        problem: Option<String>,
    },
    Start(Start),
    Stop {
        job: String,
        doing: Doing,
    },
    Rename {
        name: String,
        problem: Option<String>,
    },
    Remove,
    InPerson(InPerson),
    /// Other spools for a print that's waiting.
    Spools {
        print: RecordId,
        trays: Vec<Option<Place>>,
        wrong: Vec<Obstacle>,
    },
}

/// Seconds between looks at how old the news is.
const STEP: f64 = 0.5;

/// Keeps what printers say, so it isn't gathered for every frame.
pub fn refresh(ui: &Ui, engine: &Engine, views: &mut Vec<View>, made: &mut Option<(u64, f64)>) {
    let (changes, now) = (engine.printers.changes(), ui.input(|input| input.time));
    let current = made.is_some_and(|(seen, at)| seen == changes && now - at < STEP);
    if !current {
        (*views, *made) = (engine.printers.list(), Some((changes, now)));
    }
}

/// One line about printers that are busy or need somebody, for the sidebar.
pub fn show_news(ui: &mut Ui, views: &[View]) {
    for view in views {
        let name = &view.record.name;
        let unclear = view
            .prints
            .iter()
            .any(|print| print.body.stage == Stage::Unclear);
        if unclear {
            ui.colored_label(theme::WARNING, format!("{name} needs you"));
            continue;
        }
        let Contact::Ready(look) = &view.contact else {
            continue;
        };
        if let Some(doing) = look.doing.filter(|doing| view.fresh && doing.is_busy()) {
            let percent = look.percent.map(|percent| format!(", {percent:.0}%"));
            let percent = percent.unwrap_or_default();
            ui.small(format!("{name}: {}{percent}", words::doing(doing)));
        }
    }
}

impl PrintersPage {
    pub fn new(chosen: Option<RecordId>) -> Self {
        Self {
            chosen,
            ..Self::default()
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        refresh(ui, engine, &mut self.views, &mut self.made);
        self.filament.refresh(engine);
        if self
            .spool
            .as_mut()
            .is_some_and(|form| form.show(ui, engine))
        {
            self.spool = None;
        }
        // News gets old by itself.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let mut go = None;
        ui.horizontal(|ui| {
            ui.heading("Printers");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.views.is_empty() && ui.button("Add a printer").clicked() {
                    self.dialog = Some(Dialog::add());
                }
            });
        });
        let views = std::mem::take(&mut self.views);
        let chosen = views.iter().find(|view| Some(view.id) == self.chosen);
        match chosen.or(views.first()) {
            None => {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| {
                    ui.strong("There's no printer yet.");
                    ui.weak(
                        "Start with the simulator to see how printing works. It's only in Studio.",
                    );
                    if main_button(ui, "Add a printer").clicked() {
                        self.dialog = Some(Dialog::add());
                    }
                });
                self.show_dialog(ui, engine, None);
            }
            Some(view) => {
                if views.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        for other in &views {
                            let here = other.id == view.id;
                            if ui.selectable_label(here, &other.record.name).clicked() {
                                *self = Self::new(Some(other.id));
                            }
                        }
                    });
                }
                go = self.show_printer(ui, engine, view);
                self.show_dialog(ui, engine, Some(view));
            }
        }
        if self.views.is_empty() {
            self.views = views;
        }
        go
    }

    fn show_printer(&mut self, ui: &mut Ui, engine: &Engine, view: &View) -> Option<Go> {
        theme::sometimes(ui, |ui| {
            let mut done = false;
            if let Some(problem) = &self.problem {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(theme::ERROR, problem);
                    done = ui.button("Dismiss").clicked();
                });
            }
            if done {
                self.problem = None;
            }
        });
        let mut go = None;
        let height = ui.available_height();
        let gap = ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            let wide = (ui.available_width() - SIDE - gap).max(200.0);
            let downward = Layout::top_down(Align::Min);
            ui.allocate_ui_with_layout(vec2(wide, height), downward, |ui| {
                let page = ScrollArea::vertical().id_salt("prints").auto_shrink(false);
                page.show(ui, |ui| {
                    self.show_now(ui, engine, view);
                    self.show_unclear(ui, engine, view);
                    go = self.show_queue(ui, engine, view);
                    go = self.show_past(ui, engine, view).or(go.take());
                });
            });
            ui.allocate_ui_with_layout(vec2(SIDE, height), downward, |ui| {
                let page = ScrollArea::vertical().id_salt("printer").auto_shrink(false);
                page.show(ui, |ui| self.show_side(ui, engine, view));
            });
        });
        go
    }

    /// What the printer is doing.
    fn show_now(&mut self, ui: &mut Ui, engine: &Engine, view: &View) {
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.weak(&view.record.name);
            ui.label(RichText::new(words::state(view)).heading());
            let look = match &view.contact {
                Contact::Ready(look) if view.fresh => look,
                Contact::Lost(trouble) | Contact::Refused(trouble) => {
                    ui.label(trouble.to_string());
                    return;
                }
                Contact::Ready(_) => {
                    ui.label("Is it on? Studio keeps listening.");
                    return;
                }
                Contact::Connecting => return,
            };
            if let Some(name) = words::job(view) {
                ui.label(name);
            }
            let busy = look.doing.is_some_and(Doing::is_busy);
            if let Some(percent) = look.percent.filter(|_| busy) {
                let left = look.minutes_left.map(|minutes| {
                    let what = if minutes == 1 { "minute" } else { "minutes" };
                    format!(", {} {what} left", count(minutes as usize))
                });
                let text = format!("{percent:.0}%{}", left.unwrap_or_default());
                ui.add(ProgressBar::new(percent as f32 / 100.0).text(text));
            }
            show_heat(ui, look);
            self.show_orders(ui, engine, view, look);
        });
    }

    fn show_orders(&mut self, ui: &mut Ui, engine: &Engine, view: &View, look: &Look) {
        if let Some(order) = &view.order {
            let what = match order.body.action {
                Action::Pause => "Pausing",
                Action::Resume => "Going on",
                Action::Stop => "Stopping",
            };
            let Some(note) = &order.body.note else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{what}…"));
                });
                return;
            };
            ui.colored_label(
                theme::WARNING,
                format!("{what} may not have worked. {note}"),
            );
            ui.weak("Look at the printer. If it does what you wanted, Studio sees that by itself.");
            if ui.button("I sorted it out").clicked() {
                let done = engine.printers.looked_at_order(view.id, order.id);
                self.problem = done.err().map(|problem| problem.to_string());
            }
            return;
        }
        let (Some(job), Some(doing)) = (&look.job, look.doing) else {
            return;
        };
        if !job.sure || !doing.is_busy() {
            return;
        }
        ui.horizontal(|ui| {
            let mut order = |ui: &mut Ui, name: &str, action: Action, can: bool| {
                if can && action.fits(doing) && ui.button(name).clicked() {
                    let done = engine.printers.order(view.id, action, &job.id, doing);
                    self.problem = done.err().map(|problem| problem.to_string());
                }
            };
            order(ui, "Pause", Action::Pause, view.abilities.pause);
            order(ui, "Go on", Action::Resume, view.abilities.resume);
            // Nobody should do this by accident.
            if view.abilities.stop && ui.button("Stop…").clicked() {
                self.dialog = Some(Dialog::Stop {
                    job: job.id.clone(),
                    doing,
                });
            }
        });
    }

    /// Things that only somebody who looks at the printer can settle.
    fn show_unclear(&mut self, ui: &mut Ui, engine: &Engine, view: &View) {
        if view.record.held {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.colored_label(theme::WARNING, Obstacle::Restored.to_string());
                ui.add(Checkbox::new(
                    &mut self.looked,
                    "I looked at the printer and its plate",
                ));
                let release = ui.add_enabled_ui(self.looked, |ui| ui.button("It's fine"));
                if release.inner.clicked() {
                    let done = engine.printers.release(view.id);
                    self.settled(done);
                }
            });
        }
        let mut prints = view.prints.iter();
        let print = prints.find(|print| print.body.stage == Stage::Unclear);
        let Some(print) = print else { return };
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let name = &print.body.name;
            ui.colored_label(theme::WARNING, format!("Did {name} start?"));
            if let Some(note) = &print.body.note {
                ui.label(note);
            }
            ui.label("Studio won't send it again by itself. Look at the printer.");
            ui.weak("If it's printing, you don't have to do anything. Studio sees that by itself.");
            ui.add(Checkbox::new(
                &mut self.looked,
                "I looked at the printer and its plate",
            ));
            ui.horizontal_wrapped(|ui| {
                if !self.looked {
                    ui.disable();
                }
                let no = ui.button("It didn't start").clicked();
                let again = ui.button("It didn't start. Queue it again").clicked();
                if no || again {
                    let done = engine.printers.did_not_start(view.id, print.id, again);
                    self.settled(done);
                }
            });
        });
    }

    fn settled(&mut self, done: Result<(), Obstacle>) {
        self.problem = done.err().map(|problem| problem.to_string());
        self.looked = false;
    }

    fn show_queue(&mut self, ui: &mut Ui, engine: &Engine, view: &View) -> Option<Go> {
        let mut go = None;
        let sending = view.prints.iter().find(|print| {
            let stage = print.body.stage;
            stage.is_under_way() && stage != Stage::Unclear
        });
        if let Some(print) = sending {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "{}: {}",
                        print.body.name,
                        words::how_far(&print.body)
                    ));
                });
            });
        }
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Waiting");
            if is_only_watched(view) {
                ui.weak(Obstacle::CannotPrint.to_string());
            } else if view.waiting.is_empty() {
                ui.weak("Nothing. Slice a plate, then print it from there.");
            } else {
                ui.weak("Nothing starts by itself. You look at the printer first.");
            }
            let last = view.waiting.len().saturating_sub(1);
            for (position, print) in view.waiting.iter().enumerate() {
                ui.separator();
                go = self
                    .show_waiting(ui, engine, view, print, position == 0, position == last)
                    .or(go.take());
            }
        });
        go
    }

    fn show_waiting(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        view: &View,
        print: &Record<PrintRecord>,
        first: bool,
        last: bool,
    ) -> Option<Go> {
        let name = &print.body.name;
        ui.add(Label::new(RichText::new(name).strong()).truncate());
        for (material, place) in print.body.materials.iter().zip(&print.body.trays) {
            ui.horizontal(|ui| {
                swatch(ui, colour_of(view, place));
                ui.weak(format!("{material} from {place}"));
            });
        }
        if print.body.spools != view.record.spools.revision {
            ui.colored_label(theme::WARNING, Obstacle::SpoolsChanged.to_string());
        }
        let mut go = None;
        ui.horizontal_wrapped(|ui| {
            // Screen readers need to know which one each button is for.
            let button =
                |ui: &mut Ui, text: &str| named_button(ui, text, &format!("{text} {name}"));
            if button(ui, "Start…") {
                self.dialog = Some(Dialog::Start(Start::new(engine, print)));
            }
            let mut done = Ok(());
            if !first && button(ui, "Up") {
                done = engine.printers.move_in_queue(view.id, print.id, false);
            }
            if !last && button(ui, "Down") {
                done = engine.printers.move_in_queue(view.id, print.id, true);
            }
            if button(ui, "Spools") {
                self.dialog = Some(Dialog::Spools {
                    print: print.id,
                    trays: print.body.trays.iter().cloned().map(Some).collect(),
                    wrong: Vec::new(),
                });
            }
            if button(ui, "Layers") {
                go = Some(Go::Layers(JobId(print.body.slice)));
            }
            if button(ui, "Remove") {
                done = engine.printers.take_out(view.id, print.id);
            }
            if let Err(problem) = done {
                self.problem = Some(problem.to_string());
            }
        });
        go
    }

    fn show_past(&mut self, ui: &mut Ui, engine: &Engine, view: &View) -> Option<Go> {
        let going_on = |seen: Seen| seen.doing.is_busy() && !seen.lost;
        // What's still going on is shown at the top.
        let ended = view.prints.iter().filter(|print| {
            !print.body.stage.is_under_way() && !print.body.seen.is_some_and(going_on)
        });
        let ours = ended.map(|print| (print.id, Ok(print)));
        let elsewhere = view.elsewhere.iter();
        let elsewhere = elsewhere.filter(|print| !going_on(print.body.seen));
        let elsewhere = elsewhere.map(|print| (print.id, Err(print)));
        let mut all: Vec<_> = ours.chain(elsewhere).collect();
        if all.is_empty() {
            return None;
        }
        all.sort_by_key(|(id, ..)| std::cmp::Reverse(*id));
        let mut go = None;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong("Printed");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if all.len() > PAST && ui.button("All of them").clicked() {
                        go = Some(Go::Prints);
                    }
                });
            });
            for (id, print) in all.iter().take(PAST) {
                ui.separator();
                let (name, seen, result) = match print {
                    Ok(print) => (&print.body.name[..], print.body.seen, print.body.result),
                    Err(print) => (
                        "A print that didn't come from here",
                        Some(print.body.seen),
                        print.body.result,
                    ),
                };
                ui.add(Label::new(RichText::new(name).strong()).truncate());
                match print {
                    Ok(print) => {
                        ui.weak(words::how_far(&print.body));
                        if let Some(note) = &print.body.note {
                            ui.label(note);
                        }
                    }
                    Err(print) => drop(ui.weak(words::seen(print.body.seen))),
                }
                ui.horizontal_wrapped(|ui| {
                    if let Some(new) = rate(ui, name, seen, result) {
                        let done = engine.printers.rate(view.id, *id, new);
                        self.problem = done.err().map(|problem| problem.to_string());
                    }
                    if let Ok(print) = print
                        && named_button(ui, "Print again", &format!("Print {name} again"))
                    {
                        go = Some(Go::Print(JobId(print.body.slice), Some(print.id)));
                    }
                });
            }
        });
        go
    }

    /// Everything about the printer itself.
    fn show_side(&mut self, ui: &mut Ui, engine: &Engine, view: &View) {
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Spools");
            let known = &self.filament;
            let form = spools::show(ui, engine, view, known, &mut self.problem);
            if form.is_some() {
                self.spool = form;
            }
            // That's only needed to print.
            let can = view.fresh && !is_only_watched(view);
            if can && ui.button("Fill in what's missing…").clicked() {
                self.dialog = InPerson::new(view).map(Dialog::InPerson);
            }
        });
        if view.abilities.camera {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong("Camera");
                self.camera.show(ui, engine, view);
            });
        }
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Care");
            if let Some(problem) = care::show(ui, engine, view) {
                self.problem = Some(problem);
            }
        });
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("About");
            if let Contact::Ready(look) = &view.contact {
                let firmware = look.firmware.as_deref().unwrap_or("unknown");
                ui.weak(format!("{}, firmware {firmware}", look.model));
            }
            ui.weak(format!("Serial number {}", view.record.serial));
            if let Kind::P2s(address) = &view.record.kind {
                ui.weak(format!("At {}", address.host));
                ui.weak(
                    "Studio only listens to this printer. It hasn't been tried with a real P2S yet, \
                     so look at the printer itself before you rely on what's here.",
                );
                if ui.button("Change the connection…").clicked() {
                    self.dialog = Some(Dialog::Connection {
                        connection: Connection::new(&address.host),
                        problem: None,
                    });
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Rename").clicked() {
                    self.dialog = Some(Dialog::Rename {
                        name: view.record.name.clone(),
                        problem: None,
                    });
                }
                if ui.button("Take away…").clicked() {
                    self.dialog = Some(Dialog::Remove);
                }
            });
        });
    }

    fn show_dialog(&mut self, ui: &mut Ui, engine: &Engine, view: Option<&View>) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("printer dialog")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| match (&mut dialog, view) {
            (
                Dialog::Add {
                    real,
                    name,
                    serial,
                    connection,
                    problem,
                },
                _,
            ) => {
                ui.set_width(440.0);
                ui.strong("Add a printer");
                let before = *real;
                ui.radio_value(real, false, "A simulator");
                ui.radio_value(real, true, "A Bambu Lab P2S, to watch");
                // The name goes along, unless the user made up another one.
                if *real != before && [SIMULATOR, P2S].contains(&&name[..]) {
                    *name = if *real { P2S } else { SIMULATOR }.to_owned();
                }
                field(ui, "Name", name, 120);
                if !*real {
                    ui.weak(
                        "It only exists in Studio, and shows how printing works without a real \
                         printer.",
                    );
                    return buttons(ui, "Add the simulator", true, problem, || {
                        self.chosen = Some(engine.printers.add_simulator(name)?);
                        Ok(())
                    });
                }
                field(ui, "Serial number", serial, 64);
                connection.show(ui, engine, serial);
                let known = connection.known().filter(|_| !serial.trim().is_empty());
                buttons(ui, "Add the P2S", known.is_some(), problem, || {
                    let Some(known) = known else { return Ok(()) };
                    let (host, pin) = (&known.host, &known.fingerprint);
                    let added = engine
                        .printers
                        .add_p2s(name, serial, host, pin, &known.code)?;
                    self.chosen = Some(added);
                    Ok(())
                })
            }
            (
                Dialog::Connection {
                    connection,
                    problem,
                },
                Some(view),
            ) => {
                ui.set_width(440.0);
                ui.strong(format!("How Studio gets to {}", view.record.name));
                ui.weak("Fill in the access code again, even if it's the same.");
                connection.show(ui, engine, &view.record.serial);
                let known = connection.known();
                buttons(ui, "Use this", known.is_some(), problem, || {
                    let Some(known) = known else { return Ok(()) };
                    let (host, pin) = (&known.host, &known.fingerprint);
                    let printers = &engine.printers;
                    printers.set_address(view.id, host, pin, &known.code)
                })
            }
            (Dialog::Rename { name, problem }, Some(view)) => {
                ui.set_width(440.0);
                field(ui, "Name", name, 120);
                buttons(ui, "Rename", true, problem, || {
                    engine.printers.rename(view.id, name)
                })
            }
            (Dialog::Start(start), Some(view)) => start.show(ui, engine, view),
            (Dialog::InPerson(form), Some(view)) => form.show(ui, engine, view),
            (Dialog::Stop { job, doing }, Some(view)) => {
                ui.set_width(400.0);
                ui.strong("Stop this print?");
                ui.label("It can't go on afterwards.");
                ui.horizontal(|ui| {
                    let stop = main_button(ui, "Stop it").clicked();
                    if stop {
                        let done = engine.printers.order(view.id, Action::Stop, job, *doing);
                        self.problem = done.err().map(|problem| problem.to_string());
                    }
                    stop | ui.button("Let it print").clicked()
                })
                .inner
            }
            (Dialog::Remove, Some(view)) => {
                ui.set_width(400.0);
                ui.strong(format!("Take {} away?", view.record.name));
                ui.label(
                    "What's waiting for it won't be printed. What it printed stays in the history.",
                );
                ui.horizontal(|ui| {
                    let remove = main_button(ui, "Take it away").clicked();
                    if remove {
                        let done = engine.printers.remove(view.id);
                        self.problem = done.err().map(|problem| problem.to_string());
                    }
                    remove | ui.button("Keep it").clicked()
                })
                .inner
            }
            (
                Dialog::Spools {
                    print,
                    trays,
                    wrong,
                },
                Some(view),
            ) => {
                ui.set_width(440.0);
                let waiting = view.waiting.iter().find(|waiting| waiting.id == *print);
                let Some(waiting) = waiting else { return true };
                ui.strong(format!("Spools for {}", waiting.body.name));
                choose_spools(ui, view, &waiting.body.materials, trays);
                for obstacle in &*wrong {
                    ui.colored_label(theme::WARNING, obstacle.to_string());
                }
                ui.horizontal(|ui| {
                    let chosen: Option<Vec<_>> = trays.iter().cloned().collect();
                    let use_them =
                        ui.add_enabled_ui(chosen.is_some(), |ui| main_button(ui, "Use these"));
                    let mut done = false;
                    if use_them.inner.clicked()
                        && let Some(chosen) = chosen
                    {
                        match engine.printers.choose_spools(view.id, *print, chosen) {
                            Ok(()) => done = true,
                            Err(found) => *wrong = found,
                        }
                    }
                    done | ui.button("Close").clicked()
                })
                .inner
            }
            // The printer is gone.
            (_, None) => true,
        });
        if !shown.inner && !shown.should_close() {
            self.dialog = Some(dialog);
        } else {
            ui.ctx().request_repaint();
        }
    }
}

/// What new printers are called at first.
const SIMULATOR: &str = "Simulator";
const P2S: &str = "P2S";

impl Dialog {
    fn add() -> Self {
        Self::Add {
            real: false,
            name: SIMULATOR.to_owned(),
            serial: String::new(),
            connection: Connection::default(),
            problem: None,
        }
    }
}

/// Studio only listens to it, so nothing can be printed or stopped there.
fn is_only_watched(view: &View) -> bool {
    matches!(view.record.kind, Kind::P2s(_))
}

/// One button that does it, and one that doesn't. Returns whether to close.
fn buttons(
    ui: &mut Ui,
    text: &str,
    ready: bool,
    problem: &mut Option<String>,
    act: impl FnOnce() -> Result<(), Obstacle>,
) -> bool {
    if let Some(problem) = problem {
        ui.colored_label(theme::ERROR, &*problem);
    }
    let mut done = false;
    ui.horizontal(|ui| {
        let act_now = ui.add_enabled_ui(ready, |ui| main_button(ui, text));
        if act_now.inner.clicked() {
            match act() {
                Ok(()) => done = true,
                Err(why) => *problem = Some(why.to_string()),
            }
        }
        done |= ui.button("Close").clicked();
    });
    done
}

/// A list of fitting spools for each material.
pub fn choose_spools(
    ui: &mut Ui,
    view: &View,
    materials: &[String],
    chosen: &mut Vec<Option<Place>>,
) {
    chosen.resize(materials.len(), None);
    for (material, chosen) in materials.iter().zip(chosen) {
        ui.label(format!("{material} from"));
        let fitting = words::trays(view).iter();
        let fitting = fitting.filter(|tray| view.material(&tray.place) == Some(material));
        let mut any = false;
        for tray in fitting {
            any = true;
            ui.horizontal(|ui| {
                swatch(ui, tray.colour);
                let here = chosen.as_ref() == Some(&tray.place);
                if ui.radio(here, tray.place.to_string()).clicked() {
                    *chosen = Some(tray.place.clone());
                }
                let mut checked = view.facts.spools.iter();
                let checked = checked.find(|spool| spool.place == tray.place);
                if let Some(grams) = checked.and_then(|spool| spool.grams) {
                    ui.weak(format!("about {grams:.0} g left"));
                }
            });
        }
        if !any {
            ui.colored_label(
                theme::WARNING,
                format!("There's no {material} in this printer, as far as it knows."),
            );
        }
    }
}

/// Asks how a print turned out, or shows what the user said.
pub fn rate(
    ui: &mut Ui,
    name: &str,
    seen: Option<Seen>,
    result: Option<Verdict>,
) -> Option<Verdict> {
    let ended = seen.is_some_and(|seen| seen.doing.has_ended() || seen.lost);
    if !ended {
        return None;
    }
    let mut new = None;
    for verdict in [Verdict::Good, Verdict::CouldBeBetter, Verdict::Bad] {
        let text = words::verdict(verdict);
        let label = ui.selectable_label(result == Some(verdict), text);
        let words = format!("{name} turned out: {text}");
        let on = result == Some(verdict);
        label.widget_info(|| {
            eframe::egui::WidgetInfo::selected(eframe::egui::Role::Button, true, on, &words)
        });
        if label.clicked() {
            new = Some(verdict);
        }
    }
    new
}

fn show_heat(ui: &mut Ui, look: &Look) {
    let heat =
        |name: &str, heat: Option<f64>| heat.map(|heat| format!("{name} {} °C", plain(heat)));
    let parts = [heat("Nozzle", look.nozzle_heat), heat("bed", look.bed_heat)];
    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
    if !text.is_empty() {
        ui.weak(text);
    }
}

impl Camera {
    fn show(&mut self, ui: &mut Ui, engine: &Engine, view: &View) {
        if let Some((printer, work)) = &self.asked
            && let Some(answer) = work.answer()
        {
            let picture = answer.ok().flatten();
            self.nothing = picture.is_none();
            self.shown = picture.map(|picture| {
                let size = [picture.width as usize, picture.height as usize];
                let image = ColorImage::from_rgb(size, &picture.rgb);
                let texture = ui
                    .ctx()
                    .load_texture("camera", image, TextureOptions::LINEAR);
                (*printer, texture)
            });
            self.asked = None;
        }
        if let Some((_, texture)) = self.shown.as_ref().filter(|(id, _)| *id == view.id) {
            let width = ui.available_width();
            let size = vec2(width, width * texture.aspect_ratio().recip());
            let image = eframe::egui::Image::new((texture.id(), size));
            ui.add(image.alt_text("What the camera sees"));
            ui.small(RichText::new("A drawing by the simulator, not a photo.").weak());
        }
        if self.nothing {
            ui.weak("The camera doesn't answer. That changes nothing about printing.");
        }
        let text = if self.shown.is_some() {
            "Look again"
        } else {
            "Look at the plate"
        };
        let free = self.asked.is_none() && view.fresh;
        if ui
            .add_enabled_ui(free, |ui| ui.button(text))
            .inner
            .clicked()
        {
            self.asked = Some((view.id, engine.picture(view.id)));
        }
    }
}
