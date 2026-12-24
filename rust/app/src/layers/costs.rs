//! What a print costs, by the prices that the user filled in.

use crate::{engine::Engine, project::number, text::money, theme};
use eframe::egui::Ui;
use studio_core::Store;
use studio_ops::filament::Prices;

#[derive(Default)]
pub struct Costs {
    saved: Prices,
    now: Prices,
    problem: Option<String>,
}

impl Costs {
    pub fn load(store: &Store) -> Self {
        match Prices::load(store) {
            Ok(saved) => Self {
                now: saved.clone(),
                saved,
                problem: None,
            },
            Err(error) => Self {
                problem: Some(error.to_string()),
                ..Self::default()
            },
        }
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, material: &str, grams: f64, seconds: f64) {
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Costs");
            let known = self.now.filament.get(material).copied().unwrap_or(0.0);
            let (name, mut price) = (format!("A kilo of {material}"), known);
            number(ui, &name, " SGD", 0.0..=10_000.0, 0.1, &mut price);
            if price != known {
                self.now.filament.insert(material.to_owned(), price);
            }
            let electricity = &mut self.now.electricity;
            number(
                ui,
                "Electricity, per kWh",
                " SGD",
                0.0..=100.0,
                0.01,
                electricity,
            );
            number(
                ui,
                "The printer uses",
                " W",
                0.0..=5000.0,
                1.0,
                &mut self.now.power,
            );
            match self.now.of(material, None, grams, seconds) {
                [None, None] => {
                    ui.weak("Fill in what you pay to see what this print costs.");
                }
                [Some(filament), None] => {
                    ui.label(format!("The filament costs {}.", money(filament)));
                }
                [None, Some(electricity)] => {
                    ui.label(format!("The electricity costs {}.", money(electricity)));
                }
                [Some(filament), Some(electricity)] => {
                    ui.strong(format!("About {}", money(filament + electricity)));
                    ui.weak(format!(
                        "{} of filament and {} of electricity",
                        money(filament),
                        money(electricity)
                    ));
                }
            }
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
        });
        // Once a number is let go of.
        if self.now != self.saved && !ui.input(|input| input.pointer.any_down()) {
            self.saved = self.now.clone();
            let saved = engine.store.save(|changes| self.now.save(changes));
            self.problem = saved.err().map(|error| error.to_string());
        }
    }
}
