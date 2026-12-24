//! The spools in a printer, and what somebody checked about it in person.

use super::words::{swatch, trays};
use crate::{
    engine::Engine,
    filament::{Known, SpoolForm, any_fits, choose_spool},
    project::number,
    theme::{self, main_button, named_button},
};
use eframe::egui::{Checkbox, ComboBox, Ui, WidgetInfo};
use studio_core::{Error, RecordId};
use studio_ops::filament::{Loaded, save_spool};
use studio_printer::{
    Basis, View,
    link::{Contact, Look, Place, Tray},
    records::{CheckedSpool, Kind},
};

/// Bambu Lab sells these. A printer that knows a spool names it itself.
const MATERIALS: [&str; 8] = ["PLA", "PETG", "TPU", "ABS", "ASA", "PA", "PC", "PVA"];
const PLATES: [&str; 5] = [
    "Textured PEI Plate",
    "Smooth PEI Plate",
    "Cool Plate",
    "Engineering Plate",
    "High Temp Plate",
];
const NOZZLES: [f64; 4] = [0.2, 0.4, 0.6, 0.8];

/// Which of the user's spools is in which place. Gives back a form if the user wants to add one.
pub fn show(
    ui: &mut Ui,
    engine: &Engine,
    view: &View,
    known: &Known,
    problem: &mut Option<String>,
) -> Option<SpoolForm> {
    let all = trays(view);
    let mut form = None;
    if all.is_empty() {
        ui.weak("The printer hasn't said which spools it has.");
    }
    for tray in all {
        ui.horizontal(|ui| {
            swatch(ui, tray.colour);
            ui.label(view.material(&tray.place).unwrap_or("Unknown"));
            ui.weak(tray.place.to_string());
        });
        let there = known.there(view.id, tray).map(|spool| spool.id);
        let checked = view
            .facts
            .spools
            .iter()
            .find(|spool| spool.place == tray.place);
        if there.is_none()
            && let Some(grams) = checked.and_then(|spool| spool.grams)
        {
            ui.small(format!("About {grams:.0} g left"));
        }
        let material = view.material(&tray.place);
        let (mut chosen, mut another) = (there, false);
        if any_fits(material, &known.spools) {
            let label = format!("Spool in {}", tray.place);
            choose_spool(
                ui,
                &label,
                material,
                &known.spools,
                &mut chosen,
                &mut another,
            );
        } else {
            let name = format!("Note which spool is in {}", tray.place);
            another = named_button(ui, "Note which one…", &name);
        }
        if another {
            form = Some(SpoolForm::new(Some((view.id, tray))));
        } else if chosen != there {
            let saved = put(engine, known, view.id, tray, there, chosen);
            *problem = saved.err().map(|error| error.to_string());
        }
    }
    if view.record.kind == Kind::Simulator && !all.is_empty() {
        ui.weak("This printer isn't real, so it takes nothing from your spools.");
    }
    let unknown = || "Unknown".to_owned();
    let nozzle = view
        .nozzle
        .map_or_else(unknown, |nozzle| format!("{nozzle} mm"));
    ui.weak(format!("Nozzle: {nozzle}"));
    let plate = view.plate.clone().unwrap_or_else(unknown);
    ui.weak(format!("Plate: {plate}"));
    form
}

/// Puts another spool in this place, or none.
fn put(
    engine: &Engine,
    known: &Known,
    printer: RecordId,
    tray: &Tray,
    old: Option<RecordId>,
    new: Option<RecordId>,
) -> Result<(), Error> {
    engine.step(|changes| {
        for spool in &known.spools {
            let mut body = spool.body.clone();
            if Some(spool.id) == new {
                body.loaded = Some(Loaded {
                    printer: printer.0,
                    tray: tray.clone(),
                });
            } else if Some(spool.id) == old {
                body.loaded = None;
            } else {
                continue;
            }
            save_spool(changes, Some(spool.id), &body)?;
        }
        Ok(())
    })
}

struct Row {
    place: Place,
    /// The printer says what's on it.
    told: Option<String>,
    material: String,
    grams: f64,
}

/// What the user fills in after looking at the printer.
pub struct InPerson {
    basis: Basis,
    /// `None` if the printer tells it.
    nozzle: Option<f64>,
    plate: Option<String>,
    rows: Vec<Row>,
    looked: bool,
    problem: Option<String>,
}

impl InPerson {
    /// `None` without news from the printer.
    pub fn new(view: &View) -> Option<Self> {
        let Contact::Ready(look) = &view.contact else {
            return None;
        };
        let look: &Look = look;
        let checked = |place: &Place| view.facts.spools.iter().find(|spool| spool.place == *place);
        let rows = look.trays.iter().filter(|tray| tray.spool.is_some());
        Some(Self {
            basis: view.basis.clone(),
            nozzle: look
                .nozzle
                .is_none()
                .then(|| view.facts.nozzle.unwrap_or(0.4)),
            plate: look.plate.is_none().then(|| {
                let known = view.facts.plate.clone();
                known.unwrap_or_else(|| PLATES[0].to_owned())
            }),
            rows: rows
                .map(|tray| Row {
                    place: tray.place.clone(),
                    told: tray.material.clone(),
                    material: checked(&tray.place).map_or_else(String::new, |s| s.material.clone()),
                    grams: checked(&tray.place).and_then(|s| s.grams).unwrap_or(0.0),
                })
                .collect(),
            looked: false,
            problem: None,
        })
    }

    /// Returns true once it's done or the user closed it.
    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, view: &View) -> bool {
        ui.set_width(460.0);
        ui.strong(format!("What {} doesn't know", view.record.name));
        ui.weak("Look at the printer and fill in what's there. Leave out what you don't know.");
        if let Some(nozzle) = &mut self.nozzle {
            choose(ui, "Nozzle", format!("{nozzle} mm"), |ui| {
                for size in NOZZLES {
                    ui.selectable_value(nozzle, size, format!("{size} mm"));
                }
            });
        }
        if let Some(plate) = &mut self.plate {
            choose(ui, "Plate", plate.clone(), |ui| {
                for name in PLATES {
                    ui.selectable_value(plate, name.to_owned(), name);
                }
            });
        }
        ui.separator();
        ui.weak("How much is left on each spool, roughly. Leave it at 0 if you don't know.");
        for row in &mut self.rows {
            let place = row.place.to_string();
            if row.told.is_none() {
                let shown = if row.material.is_empty() {
                    "I don't know".to_owned()
                } else {
                    row.material.clone()
                };
                choose(ui, &place, shown, |ui| {
                    ui.selectable_value(&mut row.material, String::new(), "I don't know");
                    for name in MATERIALS {
                        ui.selectable_value(&mut row.material, name.to_owned(), name);
                    }
                });
            }
            let material = row.told.as_ref().unwrap_or(&row.material);
            if !material.is_empty() {
                let name = format!("{place}: {material}");
                number(ui, &name, " g", 0.0..=10_000.0, 1.0, &mut row.grams);
            }
        }
        ui.separator();
        ui.add(Checkbox::new(&mut self.looked, "I looked at the printer"));
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        let mut done = false;
        ui.horizontal(|ui| {
            let save = ui.add_enabled_ui(self.looked, |ui| main_button(ui, "Save"));
            if save.inner.clicked() {
                let filled = self.rows.iter().filter(|row| {
                    let known = row.told.is_some() && row.grams > 0.0;
                    known || row.told.is_none() && !row.material.is_empty()
                });
                let spools = filled.map(|row| CheckedSpool {
                    place: row.place.clone(),
                    material: row.told.clone().unwrap_or_else(|| row.material.clone()),
                    grams: Some(row.grams).filter(|grams| *grams > 0.0),
                });
                let saved = engine.printers.check_in_person(
                    view.id,
                    self.nozzle,
                    self.plate.clone(),
                    spools.collect(),
                    &self.basis,
                );
                match saved {
                    Ok(()) => done = true,
                    Err(problem) => self.problem = Some(problem.to_string()),
                }
            }
            done |= ui.button("Close").clicked();
        });
        done
    }
}

fn choose(ui: &mut Ui, name: &str, shown: String, choices: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(name);
        let list = ComboBox::from_id_salt(name)
            .width(200.0)
            .selected_text(shown);
        let list = list.show_ui(ui, choices).response;
        list.widget_info(|| WidgetInfo::labeled(eframe::egui::Role::ComboBox, true, name));
    });
}
