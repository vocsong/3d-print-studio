//! The user's spools of filament, and what prints took and cost.

use crate::{
    engine::Engine,
    project::number,
    text::{count, money, month_began, year_began},
    theme::{self, field, main_button, named_button},
};
use eframe::egui::{self, ComboBox, Grid, Id, Modal, Role, Ui, WidgetInfo};
use std::collections::BTreeMap;
use studio_core::{Error, Record, RecordId};
use studio_ops::filament::{
    Loaded, MOST_GRAMS, MOST_MONEY, Spool, Together, Used, add_up, delete_spool, save_spool,
    spools, used,
};
use studio_printer::link::Tray;

/// As printers call them. What a printer says about a place counts too, if it's something else.
const MATERIALS: [&str; 13] = [
    "PLA", "PETG", "TPU", "ABS", "ASA", "PA", "PC", "PVA", "HIPS", "PLA-CF", "PETG-CF", "PA-CF",
    "PET-CF",
];

#[derive(Default)]
pub struct FilamentPage {
    /// Read again when something changes.
    known: Known,
    /// What was used in each of these times.
    times: [(Together, BTreeMap<String, Together>); 3],
    form: Option<SpoolForm>,
    empty_ones: bool,
}

/// The user's spools, as they were read last.
#[derive(Default)]
pub struct Known {
    pub spools: Vec<Record<Spool>>,
    pub problem: Option<String>,
    changes: Option<(u64, u64)>,
}

impl Known {
    /// Says whether there may be something new.
    pub fn refresh(&mut self, engine: &Engine) -> bool {
        let changes = (engine.changes(), engine.printers.changes());
        if self.changes.replace(changes) == Some(changes) {
            return false;
        }
        match spools(&engine.store) {
            Ok(spools) => (self.spools, self.problem) = (spools, None),
            Err(error) => self.problem = Some(error.to_string()),
        }
        true
    }

    /// The spool that's in this place of a printer, as far as the user said.
    pub fn there(&self, printer: RecordId, tray: &Tray) -> Option<&Record<Spool>> {
        let mut spools = self.spools.iter();
        spools.find(|spool| spool.body.is_in(printer, tray))
    }
}

/// How much is left, such as "620 g left".
pub fn left(spool: &Spool) -> String {
    format!("{} g left", count(spool.left.round() as usize))
}

/// Whether the user has a spool that can be picked for this material.
pub fn any_fits(material: Option<&str>, spools: &[Record<Spool>]) -> bool {
    spools.iter().any(|spool| fits(material, &spool.body))
}

fn fits(material: Option<&str>, spool: &Spool) -> bool {
    !spool.empty && material.is_none_or(|material| material == spool.material)
}

/// Lets the user pick one of their spools of this material. `another` is set if they want to add
/// one.
pub fn choose_spool(
    ui: &mut Ui,
    label: &str,
    material: Option<&str>,
    spools: &[Record<Spool>],
    chosen: &mut Option<RecordId>,
    another: &mut bool,
) {
    let fits = |spool: &&Record<Spool>| fits(material, &spool.body);
    let name = |spool: &Record<Spool>| format!("{}, {}", spool.body.name, left(&spool.body));
    let known = spools.iter().find(|spool| Some(spool.id) == *chosen);
    let nothing = "Not noted";
    let list = ComboBox::from_id_salt(label)
        .width(ui.available_width().min(260.0))
        .truncate()
        .selected_text(known.map_or(nothing.to_owned(), name))
        .show_ui(ui, |ui| {
            ui.selectable_value(chosen, None, nothing);
            for spool in spools.iter().filter(fits) {
                ui.selectable_value(chosen, Some(spool.id), name(spool));
            }
            *another = ui.selectable_label(false, "Another one…").clicked();
        });
    list.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
}

/// A spool that's being added or changed.
pub struct SpoolForm {
    /// `None` for a new one.
    before: Option<Record<Spool>>,
    spool: Spool,
    problem: Option<String>,
}

impl SpoolForm {
    /// A new one, for a place in a printer if that's known.
    pub fn new(place: Option<(RecordId, &Tray)>) -> Self {
        let tray = place.map(|(_, tray)| tray);
        let material = tray.and_then(|tray| tray.material.clone());
        Self {
            before: None,
            spool: Spool {
                name: String::new(),
                material: material.unwrap_or_else(|| MATERIALS[0].to_owned()),
                colour: tray.and_then(|tray| tray.colour).unwrap_or([200; 3]),
                grams: 1000.0,
                left: 1000.0,
                price: 0.0,
                loaded: place.map(|(printer, tray)| Loaded {
                    printer: printer.0,
                    tray: tray.clone(),
                }),
                empty: false,
            },
            problem: None,
        }
    }

    fn change(spool: &Record<Spool>) -> Self {
        Self {
            before: Some(spool.clone()),
            spool: spool.body.clone(),
            problem: None,
        }
    }

    /// Returns true once it's done or the user closed it.
    pub fn show(&mut self, ui: &Ui, engine: &Engine) -> bool {
        let modal = Modal::new(Id::unique("spool")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            self.show_inside(ui, engine)
        });
        shown.inner || shown.should_close()
    }

    fn show_inside(&mut self, ui: &mut Ui, engine: &Engine) -> bool {
        let spool = &mut self.spool;
        ui.strong(match self.before {
            Some(_) => "Change this spool",
            None => "Add a spool",
        });
        field(ui, "What you call it", &mut spool.name, 100);
        ui.horizontal(|ui| {
            ui.label("Material");
            let list = ComboBox::from_id_salt("spool material").selected_text(&spool.material);
            let list = list.show_ui(ui, |ui| {
                for name in MATERIALS {
                    ui.selectable_value(&mut spool.material, name.to_owned(), name);
                }
            });
            list.response
                .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Material"));
            ui.label("Colour");
            let colour = ui.color_edit_button_srgb(&mut spool.colour);
            colour.widget_info(|| WidgetInfo::labeled(Role::ColorWell, true, "Colour"));
        });
        let new = self.before.is_none() && spool.left == spool.grams;
        let grams = 1.0..=MOST_GRAMS;
        number(
            ui,
            "On it when it was new",
            " g",
            grams,
            1.0,
            &mut spool.grams,
        );
        if new {
            // Most new spools are full.
            spool.left = spool.grams;
        }
        number(
            ui,
            "On it now",
            " g",
            0.0..=MOST_GRAMS,
            1.0,
            &mut spool.left,
        );
        number(
            ui,
            "It cost",
            " SGD",
            0.0..=MOST_MONEY,
            0.1,
            &mut spool.price,
        );
        ui.weak(
            "Weigh the spool and take off what an empty one weighs, often about 250 g, to know \
             what's on it. Without a price, the usual one for its material counts.",
        );
        if self.before.is_some() {
            ui.checkbox(&mut spool.empty, "It's used up");
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        let mut done = false;
        ui.horizontal(|ui| {
            if main_button(ui, "Save").clicked() {
                let before = self.before.as_ref();
                let saved = engine.step(|changes| save_spool(changes, before, &self.spool));
                done = saved.is_ok();
                self.problem = saved.err().map(|error| error.to_string());
            }
            done |= ui.button("Close").clicked();
            if let Some(id) = self.before.as_ref().map(|before| before.id) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let delete = ui.button("Delete it");
                    let about = "For one that was added by mistake. Prints keep their costs.";
                    if delete.on_hover_text(about).clicked() {
                        let gone = engine.step(|changes| delete_spool(changes, id));
                        done = gone.is_ok();
                        self.problem = gone.err().map(|error| error.to_string());
                    }
                });
            }
        });
        done
    }
}

impl FilamentPage {
    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine) {
        if self.known.refresh(engine)
            && let Err(error) = self.read(engine)
        {
            self.known.problem = Some(error.to_string());
        }
        ui.horizontal(|ui| {
            ui.heading("Filament");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if main_button(ui, "Add a spool").clicked() {
                    self.form = Some(SpoolForm::new(None));
                }
            });
        });
        ui.weak(
            "What's left on your spools, by what the slicer says that each print takes. Say under \
             Printers which spool is where.",
        );
        ui.add_space(6.0);
        if let Some(problem) = &self.known.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        self.show_times(ui);
        let empty = self.known.spools.iter().filter(|spool| spool.body.empty);
        let empty = empty.count();
        if self.known.spools.len() == empty {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.strong("No spools yet.");
                ui.weak("Add the ones you have, to see what's left on them and what prints cost.");
            });
        }
        let names: BTreeMap<_, _> = {
            let printers = engine.printers.list().into_iter();
            let printers = printers.map(|view| (view.id.0, view.record.name));
            printers.collect()
        };
        let mut change = None;
        for spool in &self.known.spools {
            if spool.body.empty && !self.empty_ones {
                continue;
            }
            show_spool(ui, spool, &names, &mut change);
        }
        if let Some(form) = change {
            self.form = Some(form);
        }
        if empty > 0 {
            let text = format!("Show the ones that are used up ({empty})");
            ui.checkbox(&mut self.empty_ones, text);
        }
        if self.form.as_mut().is_some_and(|form| form.show(ui, engine)) {
            self.form = None;
        }
    }

    fn read(&mut self, engine: &Engine) -> Result<(), Error> {
        let all = used(&engine.store)?.into_iter().map(|(_, used)| used.body);
        let all: Vec<Used> = all.collect();
        let since = [month_began(), year_began(), f64::MIN];
        self.times = since.map(|since| add_up(&all, since));
        Ok(())
    }

    fn show_times(&self, ui: &mut Ui) {
        let [.., (whole, each)] = &self.times;
        if whole.prints == 0 {
            return;
        }
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let grid = Grid::new("used filament")
                .num_columns(4)
                .spacing([28.0, 6.0]);
            grid.show(ui, |ui| {
                ui.strong("Used");
                for name in ["This month", "This year", "In all"] {
                    ui.weak(name);
                }
                ui.end_row();
                ui.label("Prints");
                for (whole, _) in &self.times {
                    ui.label(count(whole.prints));
                }
                ui.end_row();
                for material in each.keys() {
                    ui.label(material);
                    for (_, each) in &self.times {
                        let grams = each.get(material).map_or(0.0, |all| all.grams);
                        ui.label(weight(grams));
                    }
                    ui.end_row();
                }
                ui.label("Cost");
                for (whole, _) in &self.times {
                    ui.label(if whole.prints == whole.unknown {
                        "–".to_owned()
                    } else {
                        money(whole.money)
                    });
                }
                ui.end_row();
            });
            if whole.unknown > 0 {
                let prints = crate::text::plural(whole.unknown, "print");
                ui.weak(format!("Without {prints} that had no price."));
            }
        });
        ui.add_space(6.0);
    }
}

fn weight(grams: f64) -> String {
    if grams < 10.0 {
        format!("{grams:.1} g")
    } else if grams < 1000.0 {
        format!("{grams:.0} g")
    } else {
        format!("{:.2} kg", grams / 1000.0)
    }
}

fn show_spool(
    ui: &mut Ui,
    spool: &Record<Spool>,
    printers: &BTreeMap<i64, String>,
    change: &mut Option<SpoolForm>,
) {
    let body = &spool.body;
    theme::row(
        ui,
        &body.name,
        |ui| {
            ui.horizontal(|ui| {
                crate::printers::words::swatch(ui, Some(body.colour));
                let whole = count(body.grams.round() as usize);
                let left = if body.empty {
                    "used up".to_owned()
                } else {
                    format!("{} of {whole} g left", count(body.left.round() as usize))
                };
                ui.label(format!("{}, {left}", body.material));
                if body.price > 0.0 {
                    ui.weak(money(body.price));
                }
            });
            let place = body.loaded.as_ref().and_then(|loaded| {
                let printer = printers.get(&loaded.printer)?;
                Some(format!("In {printer}, {}", loaded.tray.place))
            });
            if let Some(place) = place {
                ui.weak(place);
            }
        },
        |ui| {
            // Screen readers need to know which spool each button is for.
            if named_button(ui, "Change…", &format!("Change {}", body.name)) {
                *change = Some(SpoolForm::change(spool));
            }
        },
    );
}
