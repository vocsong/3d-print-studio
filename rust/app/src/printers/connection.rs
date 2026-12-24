//! How Studio gets to a printer in the user's network: its address, its access code, and the only
//! certificate that the code may go to.

use crate::{
    engine::{Engine, Working},
    theme::{self, field},
};
use eframe::egui::{Checkbox, RichText, Ui};
use studio_core::Secret;
use studio_printer::p2s::Certificate;

#[derive(Default)]
pub struct Connection {
    host: String,
    code: String,
    looking: Option<(String, Working<Certificate>)>,
    /// What answered, and at which address that was.
    found: Option<(String, Certificate)>,
    /// The user says that this is their printer.
    mine: bool,
    problem: Option<String>,
}

/// Everything that's needed, and the user is sure about it.
pub struct Known {
    pub host: String,
    pub fingerprint: String,
    pub code: Secret,
}

impl Connection {
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            ..Self::default()
        }
    }

    pub fn known(&self) -> Option<Known> {
        let (host, certificate) = self.found.as_ref()?;
        let sure = self.mine && *host == self.host.trim() && !self.code.is_empty();
        sure.then(|| Known {
            host: host.clone(),
            fingerprint: certificate.fingerprint.clone(),
            code: Secret::new(self.code.clone()),
        })
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, serial: &str) {
        if let Some((host, work)) = &self.looking
            && let Some(answer) = work.answer()
        {
            match answer {
                Ok(certificate) => self.found = Some((host.clone(), certificate)),
                Err(problem) => self.problem = Some(problem),
            }
            self.looking = None;
        }
        field(ui, "Address", &mut self.host, 253).on_hover_text("Such as 192.168.1.20");
        theme::secret_field(ui, "Access code", &mut self.code, 128);
        ui.weak("Turn on LAN mode on the printer. Its network settings show both of these.");
        let host = self.host.trim();
        if self.found.as_ref().is_some_and(|(at, _)| at != host) {
            (self.found, self.mine) = (None, false);
        }
        if self.looking.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking who answers there…");
            });
            return;
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::WARNING, problem);
        }
        let Some((_, certificate)) = &self.found else {
            let look = ui.add_enabled_ui(!host.is_empty(), |ui| ui.button("Look for the printer"));
            if look.inner.clicked() {
                self.problem = None;
                self.looking = Some((host.to_owned(), engine.look_at(host)));
            }
            return;
        };
        match &certificate.name {
            Some(name) if name.eq_ignore_ascii_case(serial.trim()) => {
                ui.label(format!(
                    "{name} answers there. That's the serial number you filled in."
                ));
            }
            Some(name) => {
                let text = format!(
                    "{name} answers there. That isn't the serial number you filled in, so this may \
                     be another printer."
                );
                ui.colored_label(theme::WARNING, text);
            }
            None => {
                let text = "Something answers there, but it doesn't say which printer it is.";
                ui.colored_label(theme::WARNING, text);
            }
        }
        ui.weak("Its certificate has this fingerprint:");
        let groups = certificate.fingerprint.as_bytes().chunks(8);
        let groups: Vec<_> = groups.map(String::from_utf8_lossy).collect();
        for line in groups.chunks(4) {
            ui.label(RichText::new(line.join(" ")).monospace().small());
        }
        ui.add(Checkbox::new(&mut self.mine, "This is my printer"));
        ui.weak(
            "Nothing was sent yet. From now on, the access code only goes to this certificate, and \
             it's kept in the system's password store. Something else in your network could pretend \
             to be a printer, so only say so if you trust everything in it.",
        );
    }
}
