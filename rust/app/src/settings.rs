//! What the user chose for the whole app.

mod chat;
mod library;
mod meshy;
mod report;
mod slicer;

use crate::{
    ChooseFile, Tell,
    backups::Backups,
    commands::show_keys,
    engine::Engine,
    news::show_choice,
    theme::{self, main_button, named_button, secret_field},
    watching::Watching,
};
use chat::ChatForm;
use eframe::egui::Ui;
use library::LibraryFacts;
use meshy::MeshyForm;
use report::ReportForm;
use studio_core::Secret;
use studio_ops::Places;
use studio_providers::{Connection, MOST_KEY, Service};

#[derive(Default)]
pub struct SettingsPage {
    services: Vec<ServiceForm>,
    chat: Option<ChatForm>,
    meshy: Option<MeshyForm>,
    library: Option<LibraryFacts>,
    /// Something about the library that didn't work.
    trouble: Option<String>,
    /// Something about the slicer's folder that didn't work.
    slicer_trouble: Option<String>,
    news_trouble: Option<String>,
    watch_trouble: Option<String>,
    report: ReportForm,
    about_trouble: Option<String>,
    /// Which state of the library this is from.
    changes: Option<u64>,
    problem: Option<String>,
}

struct ServiceForm {
    service: Service,
    state: Connection,
    key: String,
    /// The user wants to put in another key.
    changing: bool,
    problem: Option<String>,
}

/// What it does, and where a key comes from.
fn about(service: Service) -> (&'static str, &'static str) {
    match service {
        Service::Brave => (
            "Searches the web, so it finds models on all six sites. You need an account at Brave. \
             Look there what it costs.",
            "https://api-dashboard.search.brave.com/",
        ),
        Service::MyMiniFactory => (
            "Searches only MyMiniFactory, but it knows who made a model and its licence. You need \
             a key for its API.",
            "https://www.myminifactory.com/pages/for-developers",
        ),
        // These have forms of their own.
        Service::Chat | Service::Meshy => ("", ""),
    }
}

impl SettingsPage {
    /// `graphics` is what draws the window.
    pub fn new(graphics: String) -> Self {
        let mut page = Self::default();
        page.report.graphics = graphics;
        page
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        places: &Places,
        (backups, watching): (&mut Backups, &mut Watching),
        choose_file: &mut ChooseFile,
        tell: &mut Tell,
    ) {
        self.load(engine, places);
        ui.heading("Settings");
        ui.add_space(6.0);
        ui.strong("Your library");
        if let Some(library) = &mut self.library {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                library.show(ui, engine, backups, choose_file, &mut self.trouble);
            });
        }
        ui.add_space(10.0);
        ui.strong("New models");
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            watching.show(ui, engine, choose_file, &mut self.watch_trouble);
        });
        ui.add_space(10.0);
        ui.strong("Slicing");
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            slicer::show(ui, engine, choose_file, &mut self.slicer_trouble);
        });
        ui.add_space(10.0);
        ui.strong("Messages");
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            show_choice(ui, engine, tell, &mut self.news_trouble);
        });
        ui.add_space(10.0);
        ui.strong("Searching the web");
        ui.weak(
            "These are off until you turn them on. What you look for then goes to them, together \
             with your key, and nothing else does. Keys are kept in the system's password store.",
        );
        theme::sometimes(ui, |ui| {
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
        });
        for form in &mut self.services {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                form.show(ui, engine);
            });
        }
        ui.add_space(10.0);
        ui.strong("Asking for changes in words");
        ui.weak(
            "With a language model, you can say what should change in a project. It suggests \
             something, you see what that would do, and nothing changes until you apply it.",
        );
        if let Some(chat) = &mut self.chat {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                chat.show(ui, engine);
            });
        }
        ui.add_space(10.0);
        ui.strong("Having models made");
        if let Some(meshy) = &mut self.meshy {
            theme::panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                meshy.show(ui, engine);
            });
        }
        ui.add_space(10.0);
        ui.strong("Keys");
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            show_keys(ui);
        });
        ui.add_space(10.0);
        ui.strong("If something is wrong");
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.report.show(ui, engine, choose_file);
        });
        ui.add_space(10.0);
        ui.strong("About");
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            report::show_about(ui, &mut self.about_trouble);
        });
    }

    fn load(&mut self, engine: &Engine, places: &Places) {
        let changes = engine.changes();
        if self.changes == Some(changes) {
            return;
        }
        self.changes = Some(changes);
        match LibraryFacts::read(engine, places) {
            Ok(library) => self.library = Some(library),
            Err(error) => self.problem = Some(error.to_string()),
        }
        match ChatForm::read(engine, self.chat.take()) {
            Ok(chat) => self.chat = Some(chat),
            Err(problem) => self.problem = Some(problem),
        }
        match MeshyForm::read(engine, self.meshy.take()) {
            Ok(meshy) => self.meshy = Some(meshy),
            Err(problem) => self.problem = Some(problem),
        }
        for service in Service::SEARCH {
            match engine.connections.get(service) {
                Err(error) => self.problem = Some(error.to_string()),
                Ok(state) => match self.services.iter_mut().find(|s| s.service == service) {
                    Some(known) => known.state = state,
                    None => self.services.push(ServiceForm {
                        service,
                        state,
                        key: String::new(),
                        changing: false,
                        problem: None,
                    }),
                },
            }
        }
    }
}

impl ServiceForm {
    fn show(&mut self, ui: &mut Ui, engine: &Engine) {
        let service = self.service;
        let name = service.name();
        let (what, site) = about(service);
        let Connection { on, has_key } = self.state;
        ui.horizontal(|ui| {
            ui.strong(name);
            theme::chip(ui, if on { "On" } else { "Off" });
        });
        ui.weak(what);
        let mut done = None;
        if !has_key || self.changing {
            let label = format!("Key for {name}");
            secret_field(ui, &label, &mut self.key, MOST_KEY);
            ui.horizontal_wrapped(|ui| {
                let any = !self.key.trim().is_empty();
                let save = ui.add_enabled_ui(any, |ui| main_button(ui, "Save the key and turn on"));
                if save.inner.clicked() {
                    // People often copy a space or a line break with it.
                    let key = Secret::new(self.key.trim().to_owned());
                    done = Some(engine.connections.turn_on(service, Some(&key)));
                }
                if self.changing && ui.button("Leave the key as it is").clicked() {
                    (self.changing, self.problem) = (false, None);
                    self.key.clear();
                }
                ui.hyperlink_to("Get a key", site);
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                let button = |ui: &mut Ui, text: &str| {
                    // Screen readers need to know which service each button is for.
                    named_button(ui, text, &format!("{text}: {name}"))
                };
                if on && button(ui, "Turn off") {
                    done = Some(engine.connections.turn_off(service));
                }
                if !on && button(ui, "Turn on") {
                    done = Some(engine.connections.turn_on(service, None));
                }
                if button(ui, "Use another key") {
                    self.changing = true;
                }
                if button(ui, "Forget the key") {
                    done = Some(engine.connections.forget_key(service));
                }
            });
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        match done {
            None => {}
            Some(Err(error)) => self.problem = Some(error.to_string()),
            Some(Ok(())) => {
                (self.changing, self.problem) = (false, None);
                self.key.clear();
                engine.changed();
            }
        }
    }
}
