//! Choosing where a sliced plate gets printed. It goes into that printer's queue.

use crate::{
    engine::Engine,
    filament::{Known, left},
    printers::{choose_spools, refresh, words::trays},
    theme::{self, main_button},
};
use eframe::egui::{Id, Modal, Ui};
use studio_core::{JobId, RecordId};
use studio_printer::{Needs, Obstacle, View, link::Place};
use studio_slicer::slice_result;

pub struct PrintDialog {
    slice: JobId,
    /// The print that this one repeats.
    again: Option<RecordId>,
    needs: Result<Needs, String>,
    /// What the slicer says that it takes.
    grams: Option<f64>,
    filament: Known,
    views: Vec<View>,
    made: Option<(u64, f64)>,
    printer: Option<RecordId>,
    trays: Vec<Option<Place>>,
    wrong: Vec<Obstacle>,
}

pub enum Done {
    Closed,
    /// It's in this printer's queue.
    Queued(RecordId),
    AddPrinter,
}

/// What the slicer says that a slice takes.
fn grams_of(engine: &Engine, slice: JobId) -> Option<f64> {
    let job = engine.store.job(slice).ok()?;
    Some(slice_result(&job).ok()?.summary.grams)
}

impl PrintDialog {
    /// Says so if the spool that's there probably doesn't have enough on it.
    fn too_little(&self, view: &View) -> Option<String> {
        let place = self.trays.first()?.as_ref()?;
        let tray = trays(view).iter().find(|tray| tray.place == *place)?;
        let spool = &self.filament.there(view.id, tray)?.body;
        let grams = self.grams.filter(|grams| *grams > spool.left)?;
        Some(format!(
            "There may be too little on that spool: it has about {}, and this takes {grams:.0} g.",
            left(spool).trim_end_matches(" left")
        ))
    }

    pub fn new(engine: &Engine, slice: JobId, again: Option<RecordId>) -> Self {
        let needs = engine.printers.needs(slice);
        Self {
            slice,
            again,
            needs: needs.map_err(|problem| problem.to_string()),
            grams: grams_of(engine, slice),
            filament: Known::default(),
            views: Vec::new(),
            made: None,
            printer: None,
            trays: Vec::new(),
            wrong: Vec::new(),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Done> {
        refresh(ui, engine, &mut self.views, &mut self.made);
        self.filament.refresh(engine);
        let modal = Modal::new(Id::unique("print dialog")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            self.show_inside(ui, engine)
        });
        let close = shown.should_close();
        shown.inner.or(close.then_some(Done::Closed))
    }

    fn show_inside(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Done> {
        let needs = match &self.needs {
            Ok(needs) => needs,
            Err(problem) => {
                ui.colored_label(theme::ERROR, problem);
                return ui.button("Close").clicked().then_some(Done::Closed);
            }
        };
        ui.strong(format!("Print {}", needs.name));
        let chosen = self.views.iter().find(|view| Some(view.id) == self.printer);
        let Some(view) = chosen.or(self.views.first()) else {
            ui.label("There's no printer yet.");
            return ui
                .horizontal(|ui| {
                    let add = main_button(ui, "Add one").clicked();
                    let close = ui.button("Close").clicked();
                    let add = add.then_some(Done::AddPrinter);
                    add.or(close.then_some(Done::Closed))
                })
                .inner;
        };
        let mut printer = view.id;
        if self.views.len() > 1 {
            for other in &self.views {
                ui.radio_value(&mut printer, other.id, &other.record.name);
            }
        } else {
            ui.label(format!("On {}", view.record.name));
        }
        let (mut done, mut ready) = (None, false);
        if printer != view.id {
            self.trays.clear();
            self.wrong.clear();
        } else if !view.fresh {
            ui.colored_label(
                theme::WARNING,
                "There's no news from this printer. Is it on?",
            );
        } else if !view.abilities.print {
            ui.colored_label(theme::WARNING, Obstacle::CannotPrint.to_string());
        } else {
            choose_spools(ui, view, &needs.materials, &mut self.trays);
            if let Some(text) = self.too_little(view) {
                ui.colored_label(theme::WARNING, text);
            }
            for obstacle in &self.wrong {
                ui.colored_label(theme::ERROR, obstacle.to_string());
            }
            ui.weak("It only starts once you've looked at the printer and said so.");
            ready = true;
        }
        let id = view.id;
        ui.horizontal(|ui| {
            let trays: Option<Vec<_>> = self.trays.iter().cloned().collect();
            let trays = trays.filter(|_| ready);
            let queue =
                ui.add_enabled_ui(trays.is_some(), |ui| main_button(ui, "Put it in the queue"));
            if queue.inner.clicked()
                && let Some(trays) = trays
            {
                match engine.printers.queue(id, self.slice, trays, self.again) {
                    Ok(_) => done = Some(Done::Queued(id)),
                    Err(wrong) => self.wrong = wrong,
                }
            }
            if ui.button("Close").clicked() {
                done = Some(Done::Closed);
            }
        });
        self.printer = Some(printer);
        done
    }
}
