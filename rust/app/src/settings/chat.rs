//! Which language model suggests changes, and what was sent to it.

use crate::{
    engine::{Engine, Working},
    text::{ago, count},
    theme::{self, field, main_button, secret_field},
};
use eframe::egui::{CollapsingHeader, ComboBox, Ui};
use studio_core::{ProjectId, Record, Secret};
use studio_providers::{
    ChatConnection, ChatPlace, MOST_KEY, Service,
    chat::{Sent, forget_sent, sent},
};

pub struct ChatForm {
    state: ChatConnection,
    place: ChatPlace,
    key: String,
    /// The user wants to change what's there.
    changing: bool,
    trying: Option<Working<Option<Vec<String>>>>,
    works: bool,
    /// The models that are there, if the one that's filled in isn't.
    names: Vec<String>,
    problem: Option<String>,
    /// What was sent, with the name of the project it was about.
    sent: Vec<(Record<Sent>, String)>,
}

impl ChatForm {
    pub fn read(engine: &Engine, old: Option<Self>) -> Result<Self, String> {
        let read = || -> Result<_, studio_core::Error> {
            let state = engine.connections.chat()?;
            let mut all = Vec::new();
            for one in sent(&engine.store)? {
                let project = engine.store.project(ProjectId(one.body.project));
                let title = project.map_or_else(|_| "a project".to_owned(), |p| p.title);
                all.push((one, title));
            }
            Ok((state, all))
        };
        let (state, sent) = read().map_err(|error| error.to_string())?;
        Ok(match old {
            Some(old) => Self { state, sent, ..old },
            None => Self {
                place: state.place.clone(),
                state,
                key: String::new(),
                changing: false,
                trying: None,
                works: false,
                names: Vec::new(),
                problem: None,
                sent,
            },
        })
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine) {
        if let Some(Some(answer)) = self.trying.as_ref().map(Working::answer) {
            self.trying = None;
            match answer {
                Ok(None) => self.works = true,
                Ok(Some(names)) => {
                    let model = &self.state.place.model;
                    self.problem = Some(format!("There's no model called {model} there."));
                    self.names = names;
                }
                Err(problem) => self.problem = Some(problem),
            }
        }
        let ChatConnection {
            on, has_key, place, ..
        } = self.state.clone();
        ui.horizontal(|ui| {
            ui.strong("Language model");
            theme::chip(ui, if on { "On" } else { "Off" });
        });
        ui.weak(
            "Any service that can be asked the way OpenAI's can. You need a key there, and it may \
             cost something each time.",
        );
        let mut done = None;
        if !has_key || self.changing {
            done = self.show_form(ui, engine);
        } else {
            ui.label(format!("{} at {}", place.model, place.host()));
            ui.horizontal_wrapped(|ui| {
                let services = &engine.connections;
                if on && ui.button("Turn it off").clicked() {
                    done = Some(services.turn_off(Service::Chat));
                }
                if !on && ui.button("Turn it on").clicked() {
                    done = Some(services.turn_on_chat(&place, None));
                }
                let free = self.trying.is_none();
                let try_it = ui.add_enabled_ui(on && free, |ui| ui.button("Try it"));
                if try_it.inner.clicked() {
                    (self.works, self.problem) = (false, None);
                    self.trying = Some(engine.try_chat());
                }
                if ui.button("Change it").clicked() {
                    (self.changing, self.place) = (true, place.clone());
                }
                if ui.button("Forget its key").clicked() {
                    done = Some(services.forget_key(Service::Chat));
                }
            });
        }
        if self.trying.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking whether it's there…");
            });
        }
        if self.works {
            ui.label("It works. The key is right, and the model is there.");
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        match done {
            None => {}
            Some(Err(error)) => self.problem = Some(error.to_string()),
            Some(Ok(())) => {
                (self.changing, self.works) = (false, false);
                (self.problem, self.trying) = (None, None);
                self.key.clear();
                self.names.clear();
                engine.changed();
            }
        }
        self.show_sent(ui, engine);
    }

    fn show_form(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
    ) -> Option<Result<(), studio_core::Error>> {
        let mut done = None;
        field(ui, "Address", &mut self.place.url, 512);
        field(ui, "Model", &mut self.place.model, 120);
        if !self.names.is_empty() {
            let label = ui.small("Models that are there");
            ComboBox::from_id_salt("models")
                .selected_text("Pick one")
                .show_ui(ui, |ui| {
                    for name in &self.names {
                        let here = *name == self.place.model;
                        if ui.selectable_label(here, name).clicked() {
                            self.place.model.clone_from(name);
                        }
                    }
                })
                .response
                .labelled_by(label.id);
        }
        let known = self.state.has_key;
        let label = if known {
            "Another key, if it changed"
        } else {
            "Key for the language model"
        };
        secret_field(ui, label, &mut self.key, MOST_KEY);
        ui.horizontal_wrapped(|ui| {
            let key = self.key.trim();
            let ready = (known || !key.is_empty()) && !self.place.model.trim().is_empty();
            let save = ui.add_enabled_ui(ready, |ui| main_button(ui, "Save and turn on"));
            if save.inner.clicked() {
                let key = (!key.is_empty()).then(|| Secret::new(key.to_owned()));
                let services = &engine.connections;
                done = Some(services.turn_on_chat(&self.place, key.as_ref()));
            }
            if self.changing && ui.button("Leave it as it is").clicked() {
                (self.changing, self.problem) = (false, None);
                self.key.clear();
            }
        });
        done
    }

    /// The last questions. Only what they were about, because nothing else is kept.
    fn show_sent(&self, ui: &mut Ui, engine: &Engine) {
        if self.sent.is_empty() {
            return;
        }
        let title = format!("What was sent ({})", count(self.sent.len()));
        CollapsingHeader::new(title).id_salt("sent").show(ui, |ui| {
            ui.weak(
                "The last hundred questions. Studio doesn't keep your words or the answers. \
                     The other side may.",
            );
            for (one, title) in &self.sent {
                let Sent {
                    revision,
                    parts,
                    host,
                    model,
                    answered,
                    ..
                } = &one.body;
                let parts = match parts {
                    0 => "no parts".to_owned(),
                    1 => "one part".to_owned(),
                    more => format!("{more} parts"),
                };
                let unsure = if *answered {
                    ""
                } else {
                    " It may not have arrived."
                };
                let when = ago(&one.created_at);
                ui.label(format!(
                    "{when}: {parts} of version {revision} of {title}, to {model} at \
                         {host}.{unsure}"
                ));
            }
            if ui.button("Forget this list").clicked()
                && let Err(error) = engine.step(forget_sent)
            {
                ui.colored_label(theme::ERROR, error.to_string());
            }
        });
    }
}
