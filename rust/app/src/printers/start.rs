//! Starting a print. Studio checks what it can, and asks about what it can't see.

use super::words::{colour_of, swatch};
use crate::{
    engine::Engine,
    text::duration,
    theme::{self, main_button},
};
use eframe::egui::{Checkbox, Ui};
use studio_core::{JobId, Record, RecordId};
use studio_printer::{Basis, Obstacle, View, records::PrintRecord};
use studio_slicer::slice_result;

/// What somebody saw counts for a minute.
const LONGEST: f64 = 60.0;

pub struct Start {
    pub print: RecordId,
    plate: bool,
    spools: bool,
    /// What the printer was like when the first box was ticked, and when that was.
    looked: Option<(Basis, f64)>,
    /// Why the boxes are empty again.
    again: Option<&'static str>,
    wrong: Vec<Obstacle>,
    seconds: Option<f64>,
}

impl Start {
    pub fn new(engine: &Engine, print: &Record<PrintRecord>) -> Self {
        let job = engine.store.job(JobId(print.body.slice));
        let slice = job.ok().and_then(|job| slice_result(&job).ok());
        Self {
            print: print.id,
            plate: false,
            spools: false,
            looked: None,
            again: None,
            wrong: Vec::new(),
            seconds: slice.map(|slice| slice.summary.seconds),
        }
    }

    /// Returns true once it's done or the user closed it.
    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, view: &View) -> bool {
        ui.set_width(460.0);
        let print = view.waiting.iter().find(|print| print.id == self.print);
        let Some(print) = print else {
            return true;
        };
        let print = &print.body;
        ui.strong(format!("Start {} on {}?", print.name, view.record.name));
        if let Some(seconds) = self.seconds {
            ui.label(format!("It takes about {}.", duration(seconds)));
        }
        for (material, place) in print.materials.iter().zip(&print.trays) {
            ui.horizontal(|ui| {
                swatch(ui, colour_of(view, place));
                ui.label(format!("{material} from {place}"));
            });
        }
        let in_the_way = engine.printers.in_the_way(view.id, self.print);
        for obstacle in &in_the_way {
            ui.colored_label(theme::WARNING, obstacle.to_string());
        }

        let now = ui.input(|input| input.time);
        if let Some((basis, since)) = &self.looked {
            let other = *basis != view.basis;
            if other || now - since > LONGEST {
                self.again = Some(if other {
                    "Something about the printer changed. Look again."
                } else {
                    "That was a while ago. Look again."
                });
                (self.plate, self.spools, self.looked) = (false, false, None);
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        ui.add_space(4.0);
        ui.weak("Studio can't see these. Look at the printer.");
        ui.add(Checkbox::new(
            &mut self.plate,
            "The plate is clear and clean",
        ));
        ui.add(Checkbox::new(
            &mut self.spools,
            "The spool is the one that's shown here",
        ));
        if (self.plate || self.spools) && self.looked.is_none() {
            (self.looked, self.again) = (Some((view.basis.clone(), now)), None);
        }
        if let Some(again) = self.again {
            ui.colored_label(theme::WARNING, again);
        }
        for obstacle in self
            .wrong
            .iter()
            .filter(|wrong| !in_the_way.contains(wrong))
        {
            ui.colored_label(theme::ERROR, obstacle.to_string());
        }
        let mut done = false;
        ui.horizontal(|ui| {
            let ready = in_the_way.is_empty() && self.plate && self.spools;
            let start = ui.add_enabled_ui(ready, |ui| main_button(ui, "Start printing"));
            if start.inner.clicked()
                && let Some((basis, _)) = &self.looked
            {
                match engine.printers.start_print(view.id, self.print, basis) {
                    Ok(()) => done = true,
                    Err(wrong) => self.wrong = wrong,
                }
            }
            done |= ui.button("Not now").clicked();
        });
        done
    }
}
