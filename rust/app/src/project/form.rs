//! Where the picked objects are and how large, as numbers to change.

use super::{Act, BED, plate_name, short};
use crate::theme;
use eframe::egui::{Checkbox, DragValue, Grid, Ui};
use std::ops::RangeInclusive;
use studio_edit::{Axis, Edit, MAX_TURN};
use studio_mesh::{Bounds, MAX_COORDINATE};
use studio_scene::Scene;

pub struct Form {
    /// The version and the objects these numbers are for.
    about: Option<(i64, Vec<u32>)>,
    name: String,
    /// The middle of the objects, and the height of their lowest point.
    position: [f64; 3],
    size: [f64; 3],
    turn: [f64; 3],
    proportional: bool,
    keep_on_bed: bool,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            about: None,
            name: String::new(),
            position: [0.0; 3],
            size: [0.0; 3],
            turn: [0.0; 3],
            proportional: true,
            keep_on_bed: true,
        }
    }
}

const AXES: [(Axis, &str); 3] = [(Axis::X, "X"), (Axis::Y, "Y"), (Axis::Z, "Z")];
const FAR: RangeInclusive<f64> = -MAX_COORDINATE..=MAX_COORDINATE;
/// Nothing smaller could be seen, let alone printed.
const SIZES: RangeInclusive<f64> = 0.001..=MAX_COORDINATE;
const TURNS: RangeInclusive<f64> = -MAX_TURN..=MAX_TURN;
/// How far copies are from what they were copied from.
const BESIDE: [f64; 3] = [10.0, 10.0, 0.0];

pub fn copy(objects: Vec<u32>) -> Edit {
    Edit::Duplicate {
        objects,
        by: BESIDE,
        plate: None,
    }
}

fn corner(bounds: &Bounds) -> [f64; 3] {
    let [x, y] = [0, 1].map(|axis| (bounds.min[axis] + bounds.max[axis]) / 2.0);
    [x, y, bounds.min[2]]
}

/// Which of three numbers is changing, and whether it still is.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    Still(usize),
    Done(usize),
}

impl Change {
    fn axis(self) -> usize {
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
fn is_rounding(new: f64, old: f64) -> bool {
    new == old || shown(old).parse() == Ok(new)
}

impl Form {
    /// Reads the numbers from the scene again next time.
    pub fn forget(&mut self) {
        self.about = None;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        scene: &Scene<i64>,
        revision: i64,
        selected: &[u32],
    ) -> Option<Act> {
        let chosen = || {
            let objects = scene.objects.iter();
            objects.filter(|object| selected.contains(&object.id))
        };
        let bounds = chosen().map(|object| object.bounds);
        let bounds = bounds.reduce(|a, b| a.with(&b))?;
        let about = (revision, selected.to_vec());
        if self.about.as_ref() != Some(&about) {
            self.about = Some(about);
            self.name = chosen().next()?.name.clone();
            self.position = corner(&bounds);
            self.size = bounds.size();
            self.turn = [0.0; 3];
        }

        let objects = selected.to_vec();
        let mut act = None;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let [object] = objects[..] {
                let name = theme::field(ui, "Name", &mut self.name, 160);
                let before = chosen().next().map(|object| object.name.as_str());
                if name.lost_focus() && before != Some(self.name.trim()) {
                    let name = self.name.clone();
                    act = Some(Act::Do(Edit::Rename { object, name }));
                }
            } else {
                ui.strong(format!("{} objects picked", objects.len()));
            }

            let moved = numbers(ui, "Position", "mm", FAR, 0.5, &mut self.position);
            act = act.take().or(moved.map(|change| {
                let from = corner(&bounds);
                let by = std::array::from_fn(|axis| self.position[axis] - from[axis]);
                let axis = change.axis();
                let same = is_rounding(self.position[axis], from[axis]);
                let edit = Edit::Move {
                    objects: objects.clone(),
                    by,
                };
                step(change, same, edit)
            }));

            let sized = numbers(ui, "Size", "mm", SIZES, 0.2, &mut self.size);
            act = act.take().or(sized.map(|change| {
                self.resize(&bounds, change);
                let old = bounds.size();
                let factors = std::array::from_fn(|axis| {
                    if old[axis] > 1e-9 {
                        self.size[axis] / old[axis]
                    } else {
                        1.0
                    }
                });
                // Grows from where it stands on the bed.
                let around = Some(corner(&bounds));
                let scale = Edit::Scale {
                    objects: objects.clone(),
                    factors,
                    around,
                };
                let same = is_rounding(self.size[change.axis()], old[change.axis()]);
                step(change, same, scale)
            }));
            ui.add(Checkbox::new(
                &mut self.proportional,
                "Keep the proportions",
            ));

            let turned = numbers(ui, "Turn", "degrees", TURNS, 1.0, &mut self.turn);
            act = act.take().or(turned.map(|change| {
                // Then it doesn't land on the bed either. It stays exactly where it was.
                let same = self.turn == [0.0; 3];
                step(change, same, self.turned(&objects, &bounds, self.turn))
            }));
            let quarter = buttons(ui, "Turn 90°", |name| format!("Turn 90° around {name}"));
            act = act.take().or(quarter.map(|(axis, _)| {
                let mut degrees = [0.0; 3];
                degrees[axis] = 90.0;
                Act::Do(self.turned(&objects, &bounds, degrees))
            }));
            let mirrored = buttons(ui, "Mirror", |name| format!("Mirror along {name}"));
            act = act.take().or(mirrored.map(|(_, axis)| {
                let around = middle_if_many(&objects, &bounds);
                let mirror = Edit::Mirror {
                    objects: objects.clone(),
                    axis,
                    around,
                };
                Act::Do(self.landed(&objects, mirror))
            }));
            ui.add(Checkbox::new(&mut self.keep_on_bed, "Keep it on the bed"))
                .on_hover_text("After turning or mirroring, the lowest point touches the bed.");
        });
        if act == Some(Act::DropDraft) {
            // A rounded number mustn't come along when another one changes.
            self.forget();
        }
        act
    }

    /// Fills in the other two sides.
    fn resize(&mut self, bounds: &Bounds, change: Change) {
        let axis = change.axis();
        let old = bounds.size();
        if self.proportional && old[axis] > 1e-9 {
            let factor = self.size[axis] / old[axis];
            for (side, old) in self.size.iter_mut().zip(old) {
                *side = old * factor;
            }
        }
    }

    fn turned(&self, objects: &[u32], bounds: &Bounds, degrees: [f64; 3]) -> Edit {
        let turn = Edit::Turn {
            objects: objects.to_vec(),
            degrees,
            around: middle_if_many(objects, bounds),
        };
        self.landed(objects, turn)
    }

    fn landed(&self, objects: &[u32], edit: Edit) -> Edit {
        if !self.keep_on_bed {
            return edit;
        }
        let drop = Edit::DropToBed {
            objects: objects.to_vec(),
            together: true,
        };
        Edit::Several {
            edits: vec![edit, drop],
        }
    }
}

/// What can be done to the picked objects with one click. The buttons are always there, so the
/// view below them doesn't jump.
pub fn show_actions(ui: &mut Ui, scene: &Scene<i64>, objects: &[u32]) -> Option<Act> {
    let mut edit = None;
    let ids = || objects.to_vec();
    let mut chosen = scene.objects.iter().filter(|o| objects.contains(&o.id));
    let first = chosen.next().and_then(|object| object.group);
    let one_group = first.is_some() && chosen.all(|object| object.group == first);
    let any = !objects.is_empty();
    let button = |ui: &mut Ui, enabled: bool, name: &str| {
        ui.add_enabled(enabled, eframe::egui::Button::new(name))
            .clicked()
    };
    if button(ui, any, "Drop to bed") {
        edit = Some(Edit::DropToBed {
            objects: ids(),
            together: true,
        });
    }
    if button(ui, any, "Centre") {
        edit = Some(Edit::Centre {
            objects: ids(),
            at: [BED / 2.0; 2],
        });
    }
    if button(ui, any, "Copy") {
        edit = Some(copy(ids()));
    }
    if button(ui, any, "Delete") {
        edit = Some(Edit::Delete { objects: ids() });
    }
    if one_group {
        if button(ui, true, "Ungroup") {
            edit = Some(Edit::Ungroup { objects: ids() });
        }
    } else if button(ui, objects.len() > 1, "Group") {
        edit = Some(Edit::Group { objects: ids() });
    }
    ui.add_enabled_ui(any && scene.plates.len() > 1, |ui| {
        ui.menu_button("Move to plate", |ui| {
            for (position, plate) in scene.plates.iter().enumerate() {
                let here = objects.iter().all(|id| plate.objects.contains(id));
                let name = short(&plate_name(plate, position), 30);
                if !here && ui.button(name).clicked() {
                    edit = Some(Edit::MoveToPlate {
                        objects: ids(),
                        plate: plate.id.clone(),
                    });
                }
            }
        });
    });
    edit.map(Act::Do)
}

/// Several objects turn as one. A single one turns around its own middle.
fn middle_if_many(objects: &[u32], bounds: &Bounds) -> Option<[f64; 3]> {
    let middle = |axis: usize| (bounds.min[axis] + bounds.max[axis]) / 2.0;
    (objects.len() > 1).then(|| std::array::from_fn(middle))
}

/// `same` is true if the numbers ended up where they were.
fn step(change: Change, same: bool, edit: Edit) -> Act {
    match change {
        _ if same => Act::DropDraft,
        Change::Still(_) => Act::Draft(edit),
        Change::Done(_) => Act::Do(edit),
    }
}

/// Three numbers in a row, to drag or type.
fn numbers(
    ui: &mut Ui,
    title: &str,
    unit: &str,
    range: RangeInclusive<f64>,
    speed: f64,
    values: &mut [f64; 3],
) -> Option<Change> {
    let mut change = None;
    ui.small(format!("{title} ({unit})"));
    let grid = Grid::new(title).num_columns(3).spacing([6.0, 4.0]);
    grid.show(ui, |ui| {
        ui.spacing_mut().button_padding.x = 6.0;
        for (axis, (value, (_, name))) in values.iter_mut().zip(AXES).enumerate() {
            let number = DragValue::new(value)
                .speed(speed)
                .range(range.clone())
                // Otherwise it would change numbers that nobody touched.
                .clamp_existing_to_range(false)
                .max_decimals(3)
                .custom_formatter(|value, _| shown(value))
                .prefix(format!("{name} "))
                .update_while_editing(false);
            let response = ui.add_sized([82.0, 28.0], number);
            let label = format!("{title} {name}");
            response.widget_info(|| {
                eframe::egui::WidgetInfo::labeled(eframe::egui::Role::SpinButton, true, &label)
            });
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

/// A button for each axis. Gives back which was clicked.
fn buttons(ui: &mut Ui, title: &str, name: impl Fn(&str) -> String) -> Option<(usize, Axis)> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.small(title);
        for (position, (axis, letter)) in AXES.into_iter().enumerate() {
            if theme::named_button(ui, letter, &name(letter)) {
                clicked = Some((position, axis));
            }
        }
    });
    clicked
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
