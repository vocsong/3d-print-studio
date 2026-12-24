//! For what was printed without Studio: which slice that was, and from which spool.

use crate::{
    engine::{Engine, RECENT_JOBS},
    filament::{Known, SpoolForm, choose_spool},
    text::{ago, now},
    theme::{self, main_button},
};
use eframe::egui::{Id, Modal, ScrollArea, Ui};
use studio_core::{JobId, JobState, RecordId};
use studio_ops::filament::printed_elsewhere;
use studio_slicer::{SLICE, slice_request, slice_result};

pub struct PrintedDialog {
    /// The print that a printer showed, and when that was. Otherwise it was just now.
    print: Option<(RecordId, f64)>,
    slices: Vec<Sliced>,
    /// The only one there's to say something about.
    fixed: bool,
    chosen: Option<JobId>,
    spool: Option<RecordId>,
    known: Known,
    form: Option<SpoolForm>,
    problem: Option<String>,
}

struct Sliced {
    id: JobId,
    name: String,
    material: String,
    grams: f64,
    made: String,
}

impl PrintedDialog {
    /// About this slice, or about this print of which nobody knows what it was.
    pub fn new(engine: &Engine, slice: Option<JobId>, print: Option<(RecordId, f64)>) -> Self {
        let mut slices = Vec::new();
        let jobs = engine.store.recent_jobs(RECENT_JOBS);
        let problem = jobs.as_ref().err().map(|error| error.to_string());
        for job in jobs.unwrap_or_default() {
            let wanted = slice.is_none_or(|slice| slice == job.id);
            if job.kind != SLICE || job.state != JobState::Completed || !wanted {
                continue;
            }
            if let (Ok(request), Ok(slice)) = (slice_request(&job), slice_result(&job)) {
                slices.push(Sliced {
                    id: job.id,
                    name: request.name,
                    material: slice.profile.material.trim().to_uppercase(),
                    grams: slice.summary.grams,
                    made: job.updated_at,
                });
            }
        }
        Self {
            print,
            fixed: slice.is_some(),
            chosen: slice.or(slices.first().map(|slice| slice.id)),
            slices,
            spool: None,
            known: Known::default(),
            form: None,
            problem,
        }
    }

    /// Returns true once it's done or the user closed it.
    pub fn show(&mut self, ui: &Ui, engine: &Engine) -> bool {
        self.known.refresh(engine);
        if let Some(form) = &mut self.form {
            if form.show(ui, engine) {
                self.form = None;
            }
            return false;
        }
        let modal = Modal::new(Id::unique("printed")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            self.show_inside(ui, engine)
        });
        shown.inner || shown.should_close()
    }

    fn show_inside(&mut self, ui: &mut Ui, engine: &Engine) -> bool {
        ui.strong(match self.print {
            Some(_) => "What was this print?",
            None => "You printed this",
        });
        let mut done = false;
        if self.slices.is_empty() {
            ui.label("Nothing was sliced here lately.");
            return ui.button("Close").clicked();
        }
        let before = self.chosen;
        if self.fixed {
            ui.label(&self.slices[0].name);
        } else {
            ui.weak("Pick what it was sliced as. The latest one is on top.");
            let list = ScrollArea::vertical().max_height(220.0);
            list.show(ui, |ui| {
                ui.set_width(ui.available_width());
                for slice in &self.slices {
                    let text = format!("{}, sliced {}", slice.name, ago(&slice.made));
                    ui.radio_value(&mut self.chosen, Some(slice.id), text);
                }
            });
        }
        let slice = self
            .slices
            .iter()
            .find(|slice| Some(slice.id) == self.chosen);
        let Some(slice) = slice else {
            return ui.button("Close").clicked();
        };
        if self.chosen != before {
            // Another material may not fit.
            self.spool = None;
        }
        ui.label(format!(
            "It takes {:.1} g of {}.",
            slice.grams, slice.material
        ));
        ui.label("From which spool?");
        let (material, mut another) = (Some(&slice.material[..]), false);
        let spools = &self.known.spools;
        choose_spool(ui, "Spool", material, spools, &mut self.spool, &mut another);
        if another {
            self.form = Some(SpoolForm::new(None));
        }
        for problem in self.problem.iter().chain(&self.known.problem) {
            ui.colored_label(theme::ERROR, problem);
        }
        ui.horizontal(|ui| {
            if main_button(ui, "Save").clicked() {
                let (print, at) = match self.print {
                    Some((print, at)) => (Some(print), at),
                    None => (None, now() as f64),
                };
                let saved = engine
                    .step(|changes| printed_elsewhere(changes, print, slice.id, self.spool, at));
                done = saved.is_ok();
                self.problem = saved.err().map(|error| error.to_string());
            }
            done |= ui.button("Close").clicked();
        });
        done
    }
}
