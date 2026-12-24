//! Asks a language model for a change, in the user's own words. It's only asked when the user says
//! so. What it suggests is tried out and shown like any other change, and saved only with "Apply".

use super::{Context, Form};
use crate::{
    engine::Working,
    project::{BED, GAP, MARGIN, short},
    theme::{self, main_button},
};
use eframe::egui::{Margin, TextEdit, Ui};
use serde_json::Value;
use studio_edit::{
    Edit,
    suggest::{Suggestion, Table, question, read},
};
use studio_providers::{ChatConnection, chat::About, chat::MOST_LETTERS};

/// How high a part can be, for the model to know. It's the same in every direction on a P2S.
const HIGH: f64 = 256.0;

pub struct Ask {
    picked: Vec<u32>,
    words: String,
    /// Where it goes, and from which state of the library that is.
    chat: Option<(u64, Result<ChatConnection, String>)>,
    /// The answer to come, and which version of the project it's about.
    asking: Option<(i64, Working<Value>)>,
    suggestion: Option<(i64, Suggestion)>,
    problem: Option<String>,
}

impl Ask {
    pub fn new(picked: Vec<u32>) -> Self {
        Self {
            picked,
            words: String::new(),
            chat: None,
            asking: None,
            suggestion: None,
            problem: None,
        }
    }

    fn table<'a>(&'a self, context: &Context<'a>) -> Table<'a> {
        Table {
            picked: &self.picked,
            plate: context.plate,
            bed: [BED, BED, HIGH],
            gap: GAP,
            margin: MARGIN,
        }
    }

    fn receive(&mut self, context: &Context<'_>) {
        let answer = self.asking.as_ref().and_then(|(revision, work)| {
            let answer = work.answer()?;
            Some((*revision, answer))
        });
        let Some((revision, answer)) = answer else {
            return;
        };
        self.asking = None;
        let read = |answer| read(&answer, context.scene, &self.table(context));
        match answer.and_then(read) {
            Ok(suggestion) => self.suggestion = Some((revision, suggestion)),
            Err(problem) => self.problem = Some(problem),
        }
    }

    fn send(&mut self, context: &Context<'_>, chat: &ChatConnection) {
        let question = question(context.scene, &self.table(context), &self.words);
        let about = About {
            project: context.project,
            revision: context.revision,
            parts: self.picked.len(),
        };
        let version = chat.version.clone();
        let work = context.engine.suggest(about, version, question);
        self.asking = Some((context.revision, work));
        (self.suggestion, self.problem) = (None, None);
    }
}

impl Form for Ask {
    fn title(&self) -> &str {
        "Ask for a change"
    }

    fn objects(&self) -> &[u32] {
        &self.picked
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        self.receive(context);
        let changes = context.engine.changes();
        if self.chat.as_ref().is_none_or(|(seen, _)| *seen != changes) {
            let chat = context.engine.connections.chat();
            self.chat = Some((changes, chat.map_err(|error| error.to_string())));
        }
        let chat = match self.chat.as_ref().map(|(_, chat)| chat) {
            Some(Ok(chat)) if chat.on => chat.clone(),
            Some(Err(problem)) => {
                ui.colored_label(theme::ERROR, problem);
                return;
            }
            _ => {
                ui.label("No language model is on. You can choose one under Settings.");
                return;
            }
        };
        if self.picked.is_empty() {
            ui.weak("You haven't picked a part, so this is only about new ones.");
        }
        for (at, id) in self.picked.iter().enumerate() {
            if let Some(object) = context.object(*id) {
                ui.label(format!("Part {}: {}", at + 1, short(&object.name, 40)));
            }
        }
        let label = ui.small("What should change?");
        let words = TextEdit::multiline(&mut self.words)
            .char_limit(MOST_LETTERS)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(8, 7));
        ui.add_enabled(self.asking.is_none(), words)
            .labelled_by(label.id);
        let (host, model) = (chat.place.host(), &chat.place.model);
        ui.weak(format!(
            "Your words go to {model} at {host}. So do the size and place of each picked part, how \
             it was made, and the kinds and colours of your filaments. Names and shapes stay here."
        ));
        if self.asking.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Waiting for an answer…");
            });
            return;
        }
        let any = !self.words.trim().is_empty();
        let send = ui.add_enabled_ui(any, |ui| main_button(ui, &format!("Send it to {host}")));
        if send.inner.clicked() {
            self.send(context, &chat);
            return;
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::WARNING, problem);
        }
        if let Some((_, suggestion)) = &self.suggestion {
            ui.strong("It suggests");
            for step in &suggestion.steps {
                ui.label(step);
            }
        }
    }

    fn edit(&self, context: &Context<'_>) -> Result<Edit, String> {
        match &self.suggestion {
            _ if self.asking.is_some() => Err("Nothing changes until you apply it.".to_owned()),
            Some((revision, _)) if *revision != context.revision => {
                Err("The project has changed since then. Ask again.".to_owned())
            }
            Some((_, suggestion)) => Ok(suggestion.edit.clone()),
            None => Err("Say what should change, then send it.".to_owned()),
        }
    }
}
