//! What a print costs, by the prices that the user filled in.

use crate::{engine::Engine, project::number, theme};
use eframe::egui::Ui;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use studio_core::Store;

const NAME: &str = "costs";

/// What the user pays. 0 means that it isn't filled in.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Prices {
    /// For a kilogram of each material.
    filament: BTreeMap<String, f64>,
    /// For a kilowatt-hour.
    electricity: f64,
    /// What the printer uses on average, in watts.
    power: f64,
}

#[derive(Default)]
pub struct Costs {
    saved: Prices,
    now: Prices,
    problem: Option<String>,
}

impl Prices {
    /// Of the filament and of the electricity.
    fn of(&self, material: &str, grams: f64, seconds: f64) -> [Option<f64>; 2] {
        let price = self.filament.get(material).copied().unwrap_or(0.0);
        let filament = (price > 0.0).then(|| price * grams / 1000.0);
        let known = self.electricity > 0.0 && self.power > 0.0;
        let hours = seconds / 3600.0;
        let electricity = known.then(|| hours * self.power / 1000.0 * self.electricity);
        [filament, electricity]
    }
}

/// In Singapore dollars. Very small amounts aren't nothing.
fn money(amount: f64) -> String {
    if amount < 0.005 {
        "less than SGD 0.01".to_owned()
    } else {
        format!("SGD {amount:.2}")
    }
}

impl Costs {
    pub fn load(store: &Store) -> Self {
        match store.setting::<Prices>(NAME) {
            Ok(saved) => {
                let saved = saved.unwrap_or_default();
                Self {
                    now: saved.clone(),
                    saved,
                    problem: None,
                }
            }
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
            match self.now.of(material, grams, seconds) {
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
            let saved = engine.store.save(|c| c.save_setting(NAME, &self.now));
            self.problem = saved.err().map(|error| error.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs_are_only_told_for_prices_that_are_known() {
        let mut prices = Prices::default();
        assert_eq!(prices.of("PLA", 100.0, 7200.0), [None, None]);
        prices.filament.insert("PLA".to_owned(), 25.0);
        prices.electricity = 0.3;
        assert_eq!(prices.of("PLA", 100.0, 7200.0), [Some(2.5), None]);
        prices.power = 100.0;
        // Two hours at 100 W are 0.2 kWh.
        assert_eq!(prices.of("PLA", 100.0, 7200.0), [Some(2.5), Some(0.06)]);
        assert_eq!(prices.of("PETG", 100.0, 7200.0), [None, Some(0.06)]);
        assert_eq!(
            [0.0001, 0.004, 0.006, 1.5].map(money),
            [
                "less than SGD 0.01",
                "less than SGD 0.01",
                "SGD 0.01",
                "SGD 1.50"
            ]
        );
    }
}
