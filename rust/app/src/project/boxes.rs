//! Boxes for numbers, to drag or type in.

use eframe::egui::{
    Align, DragValue, Grid, Layout, Response, Role, Ui, WidgetInfo, emath::Numeric,
};
use std::ops::RangeInclusive;
use studio_edit::{LONGEST, SHORTEST};
use studio_mesh::MAX_COORDINATE;

pub const FAR: RangeInclusive<f64> = -MAX_COORDINATE..=MAX_COORDINATE;
/// Of anything that's added or cut out.
pub const LENGTHS: RangeInclusive<f64> = SHORTEST..=LONGEST;

/// Which of three numbers is changing, and whether it still is.
#[derive(Clone, Copy, PartialEq)]
pub enum Change {
    Still(usize),
    Done(usize),
}

impl Change {
    pub fn axis(self) -> usize {
        let (Self::Still(axis) | Self::Done(axis)) = self;
        axis
    }
}

/// What a box says for a number: up to three decimals.
fn shown(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    // Tiny negative numbers would leave a lone minus sign.
    (if text == "-0" { "0" } else { text }).to_owned()
}

/// Whether a number only differs because its box didn't show every digit of the old one.
pub fn is_rounding(new: f64, old: f64) -> bool {
    new == old || shown(old).parse() == Ok(new)
}

fn number_box<'a, N: Numeric>(
    value: &'a mut N,
    range: RangeInclusive<N>,
    speed: f64,
) -> DragValue<'a> {
    DragValue::new(value)
        .speed(speed)
        .range(range)
        // Otherwise it would change numbers that nobody touched.
        .clamp_existing_to_range(false)
        .max_decimals(3)
        .custom_formatter(|value, _| shown(value))
        .update_while_editing(false)
}

fn call(response: &Response, name: &str) {
    response.widget_info(|| WidgetInfo::labeled(Role::SpinButton, true, name));
}

/// Three numbers in a row.
pub fn numbers(
    ui: &mut Ui,
    title: &str,
    unit: &str,
    range: RangeInclusive<f64>,
    speed: f64,
    values: &mut [f64; 3],
) -> Option<Change> {
    let mut change = None;
    ui.small(if unit.is_empty() {
        title.to_owned()
    } else {
        format!("{title} ({unit})")
    });
    let grid = Grid::new(title).num_columns(3).spacing([6.0, 4.0]);
    grid.show(ui, |ui| {
        ui.spacing_mut().button_padding.x = 6.0;
        for (axis, (value, name)) in values.iter_mut().zip(["X", "Y", "Z"]).enumerate() {
            let number = number_box(value, range.clone(), speed).prefix(format!("{name} "));
            let response = ui.add_sized([82.0, 28.0], number);
            call(&response, &format!("{title} {name}"));
            if response.drag_stopped() {
                change = Some(Change::Done(axis));
            } else if response.changed() {
                change = Some(if response.dragged() {
                    Change::Still(axis)
                } else {
                    Change::Done(axis)
                });
            }
        }
    });
    change
}

/// One number, with its name in front.
pub fn number<N: Numeric>(
    ui: &mut Ui,
    name: &str,
    unit: &str,
    range: RangeInclusive<N>,
    speed: f64,
    value: &mut N,
) {
    ui.horizontal(|ui| {
        ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let number = number_box(value, range, speed).suffix(unit);
            call(&ui.add_sized([104.0, 28.0], number), name);
        });
    });
}

pub fn length(ui: &mut Ui, name: &str, value: &mut f64) {
    number(ui, name, " mm", LENGTHS, 0.1, value);
}

/// A few options in a row. One of them is always picked.
pub fn choice<T: PartialEq + Clone, const N: usize>(
    ui: &mut Ui,
    name: &str,
    value: &mut T,
    options: [(T, &str); N],
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding.x = 7.0;
        ui.label(name);
        ui.spacing_mut().item_spacing.x = 2.0;
        for (option, name) in options {
            ui.selectable_value(value, option, name);
        }
    });
}

/// Which way something goes, such as a drill.
pub fn direction(ui: &mut Ui, title: &str, value: &mut [f64; 3]) {
    const WAYS: [(&str, [f64; 3]); 6] = [
        ("Down", [0.0, 0.0, -1.0]),
        ("Up", [0.0, 0.0, 1.0]),
        ("Left", [-1.0, 0.0, 0.0]),
        ("Right", [1.0, 0.0, 0.0]),
        ("Front", [0.0, -1.0, 0.0]),
        ("Back", [0.0, 1.0, 0.0]),
    ];
    numbers(ui, title, "", -1.0..=1.0, 0.01, value);
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding.x = 6.0;
        ui.spacing_mut().item_spacing.x = 2.0;
        for (name, way) in WAYS {
            if ui.selectable_label(*value == way, name).clicked() {
                *value = way;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_box_cannot_show_counts_as_rounding() {
        for (value, text) in [
            (20.0, "20"),
            (0.5, "0.5"),
            (100.0, "100"),
            (-12.3456, "-12.346"),
            (123_456.789, "123456.789"),
            (-0.0001, "0"),
            (1.0 / 3.0, "0.333"),
        ] {
            assert_eq!(shown(value), text);
            // Clicking into a box and out again isn't a change.
            assert!(is_rounding(text.parse().unwrap(), value), "{value}");
            assert!(is_rounding(value, value));
        }
        // Everything else is, however small.
        for (new, old) in [
            (500.001, 500.0),
            (0.0014, 0.001),
            (0.3334, 1.0 / 3.0),
            (999_999.999, 1_000_000.0),
        ] {
            assert!(!is_rounding(new, old), "{old} to {new}");
        }
    }
}
