//! Meshy's key, and how much it may cost.

use crate::{
    engine::Engine,
    text::count,
    theme::{self, field, main_button, secret_field},
};
use eframe::egui::Ui;
use studio_core::{Error, Secret};
use studio_providers::{Limits, MOST_KEY, MeshyConnection, Service};

const KEYS: &str = "https://docs.meshy.ai/en/api/v2/quick-start";

pub struct MeshyForm {
    state: MeshyConnection,
    used: [u64; 2],
    key: String,
    changing: bool,
    /// Limits as the user typed them: for one model, a day and a month. Nothing means no limit.
    limits: [String; 3],
    problem: Option<String>,
}

fn written(limits: Limits) -> [String; 3] {
    let text = |limit: Option<u32>| limit.map_or(String::new(), |limit| limit.to_string());
    [text(limits.each), text(limits.day), text(limits.month)]
}

/// `None` if one of them isn't a number.
fn read(limits: &[String; 3]) -> Option<Limits> {
    const MOST: u32 = 1_000_000;
    let number = |text: &String| match text.trim() {
        "" => Some(None),
        text => {
            let number = text.parse::<u32>().ok().filter(|number| *number <= MOST);
            number.map(Some)
        }
    };
    Some(Limits {
        each: number(&limits[0])?,
        day: number(&limits[1])?,
        month: number(&limits[2])?,
    })
}

impl MeshyForm {
    pub fn read(engine: &Engine, old: Option<Self>) -> Result<Self, String> {
        let state = engine.connections.meshy().map_err(|e| e.to_string())?;
        let used = engine.workshop.used().map_err(|e| e.to_string())?;
        Ok(match old {
            Some(old) => Self { state, used, ..old },
            None => Self {
                limits: written(state.limits),
                state,
                used,
                key: String::new(),
                changing: false,
                problem: None,
            },
        })
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine) {
        let (on, has_key) = (self.state.on, self.state.has_key);
        let services = &engine.connections;
        ui.horizontal(|ui| {
            ui.strong("Meshy");
            theme::chip(ui, if on { "On" } else { "Off" });
        });
        ui.weak(
            "What you want to have made goes there, with your key. Each model costs credits, which \
             you buy at Meshy. Studio always says how many before it orders one.",
        );
        let mut done: Option<Result<(), Error>> = None;
        if !has_key || self.changing {
            secret_field(ui, "Key for Meshy", &mut self.key, MOST_KEY);
            ui.horizontal_wrapped(|ui| {
                let key = self.key.trim();
                let save = ui.add_enabled_ui(!key.is_empty(), |ui| {
                    main_button(ui, "Save the key and turn Meshy on")
                });
                if save.inner.clicked() {
                    let key = Secret::new(key.to_owned());
                    done = Some(services.turn_on(Service::Meshy, Some(&key)));
                }
                if self.changing && ui.button("Leave Meshy as it is").clicked() {
                    (self.changing, self.problem) = (false, None);
                    self.key.clear();
                }
                ui.hyperlink_to("How to get a key from Meshy", KEYS);
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                if on && ui.button("Turn Meshy off").clicked() {
                    done = Some(services.turn_off(Service::Meshy));
                }
                if !on && ui.button("Turn Meshy on").clicked() {
                    done = Some(services.turn_on(Service::Meshy, None));
                }
                if ui.button("Use another key for Meshy").clicked() {
                    self.changing = true;
                }
                if ui.button("Forget the key for Meshy").clicked() {
                    done = Some(services.forget_key(Service::Meshy));
                }
            });
            ui.add_space(4.0);
            ui.label("The most it may cost, in credits. Leave a box empty for no limit.");
            ui.columns(3, |columns| {
                let names = ["For one model", "In one day", "In one month"];
                for ((ui, name), limit) in columns.iter_mut().zip(names).zip(&mut self.limits) {
                    field(ui, name, limit, 7);
                }
            });
            let limits = read(&self.limits);
            let new = limits.is_some_and(|limits| limits != self.state.limits);
            ui.horizontal(|ui| {
                let save = ui.add_enabled_ui(new, |ui| ui.button("Save the limits"));
                if let Some(limits) = limits.filter(|_| save.inner.clicked()) {
                    done = Some(services.set_limits(limits));
                }
                if limits.is_none() {
                    ui.colored_label(theme::WARNING, "Use whole numbers up to 1,000,000.");
                } else {
                    let [day, month] = self.used.map(|used| count(used as usize));
                    ui.weak(format!(
                        "Used so far: {day} today, {month} this month. Both begin at midnight UTC."
                    ));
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
