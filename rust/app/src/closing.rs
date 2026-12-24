//! What happens when the window is closed while something is still going on.

use crate::{
    backups::Backups,
    engine::Engine,
    exports::Exports,
    imports::Imports,
    theme::{self, main_button},
};
use eframe::egui::{Context, Id, Modal, Ui, ViewportCommand};

#[derive(Debug, Default)]
pub enum Closing {
    #[default]
    No,
    /// The user has to say what should happen to these.
    Asking(Vec<String>),
    /// It closes by itself once everything is done. This many things had gone wrong before.
    WhenDone { failures: usize },
    /// The user knows what stops.
    Now,
}

/// Everything that can take a while.
pub struct Work<'a> {
    pub engine: &'a Engine,
    pub backups: &'a mut Backups,
    pub exports: &'a mut Exports,
    pub imports: &'a mut Imports,
}

impl Work<'_> {
    /// Notices what's done, also while nothing is drawn.
    fn receive(&mut self) {
        self.backups.receive();
        self.exports.receive();
        self.imports.receive();
    }

    /// What's still going on, in words.
    fn going_on(&self) -> Vec<String> {
        // If the library can't be read, there's nothing to wait for either.
        let mut all = self.engine.going_on().unwrap_or_default();
        all.extend(self.backups.going_on());
        all.extend(self.exports.going_on());
        all.extend(self.imports.going_on());
        all
    }

    fn failures(&self) -> usize {
        self.engine.failures().unwrap_or_default()
            + self.backups.failures()
            + self.exports.failures()
            + self.imports.failures()
    }
}

/// So that somebody sees it.
pub fn show_window(context: &Context) {
    context.send_viewport_cmd(ViewportCommand::Minimized(false));
    context.send_viewport_cmd(ViewportCommand::Focus);
}

impl Closing {
    /// Whether the window may close now. If not, the user is asked.
    pub fn may_close(&mut self, mut work: Work<'_>) -> bool {
        work.receive();
        let going_on = work.going_on();
        if matches!(self, Self::Now) || going_on.is_empty() {
            return true;
        }
        *self = Self::Asking(going_on);
        false
    }

    /// Closes the window once everything is done, if the user wants that.
    pub fn go_on(&mut self, context: &Context, mut work: Work<'_>) {
        let Self::WhenDone { failures } = *self else {
            return;
        };
        work.receive();
        if work.failures() > failures {
            // Nobody would hear about it otherwise.
            *self = Self::No;
            show_window(context);
        } else if work.going_on().is_empty() {
            *self = Self::Now;
            context.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Goes in the sidebar, for when somebody opens the window again before it's done.
    pub fn show(&mut self, ui: &mut Ui) {
        if !matches!(self, Self::WhenDone { .. }) {
            return;
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label("Studio closes when it's done.");
            if ui.button("Keep it open").clicked() {
                *self = Self::No;
            }
        });
    }

    /// The question.
    pub fn ask(&mut self, context: &Context, work: Work<'_>) {
        let Self::Asking(going_on) = &*self else {
            return;
        };
        let modal = Modal::new(Id::unique("closing")).frame(theme::dialog());
        let shown = modal.show(context, |ui| {
            ui.set_width(460.0);
            ui.strong("Studio isn't done yet");
            for what in going_on {
                ui.label(format!("• {what}"));
            }
            ui.weak(
                "If it closes now, slicing and importing start again next time. Files that it's \
                 writing aren't saved.",
            );
            let mut next = None;
            ui.horizontal(|ui| {
                if main_button(ui, "Close when it's done").clicked() {
                    let failures = work.failures();
                    next = Some(Self::WhenDone { failures });
                }
                if ui.button("Close now").clicked() {
                    next = Some(Self::Now);
                }
                if ui.button("Keep it open").clicked() {
                    next = Some(Self::No);
                }
            });
            next
        });
        let dismissed = shown.should_close();
        let next = shown.inner.or(dismissed.then_some(Self::No));
        let Some(next) = next else { return };
        match next {
            Self::WhenDone { .. } => {
                context.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            Self::Now => context.send_viewport_cmd(ViewportCommand::Close),
            _ => {}
        }
        *self = next;
        context.request_repaint();
    }
}
