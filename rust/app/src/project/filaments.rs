//! The filaments of a project: which parts use them, and what they are.

use super::tool::{Brush, FromPicture, Item, Match, Start, next_filament};
use crate::theme::{self, main_button};
use eframe::egui::{
    Color32, CornerRadius, Response, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    WidgetInfo, vec2,
};
use studio_edit::{Edit, EditError};
use studio_scene::{Filament, Object, Scene};

const MATERIALS: [&str; 12] = [
    "PLA",
    "PLA Silk",
    "PLA Matte",
    "PETG",
    "ABS",
    "ASA",
    "TPU",
    "PA",
    "PC",
    "PVA",
    "HIPS",
    "PP",
];

const PAINT: &str = "Paint";
const MATCH: &str = "Match colours";
const FROM_PICTURE: &str = "From picture";

/// The tools for colours that work on these parts.
pub fn starts<'a>(scene: &'a Scene<i64>, selected: &'a [u32]) -> Vec<Item<'a, Start>> {
    let objects = scene.objects.iter();
    let chosen: Vec<_> = objects.filter(|o| selected.contains(&o.id)).collect();
    let mut all = Vec::new();
    if let [object] = chosen[..] {
        let paint = move || {
            let filament = next_filament(object, &scene.filaments);
            Start::tool(Brush::new(object, filament))
        };
        all.push(Item::new(PAINT, paint));
    }
    if !chosen.is_empty() && !scene.filaments.is_empty() {
        let fit = || Start::tool(Match::new(scene, selected.to_vec()));
        all.push(Item::new(MATCH, fit));
        if let [object] = chosen[..]
            && object.texture.is_some()
        {
            let take = move || Start::tool(FromPicture::new(scene, object));
            all.push(Item::new(FROM_PICTURE, take));
        }
    }
    all
}

pub fn rgb(filament: &Filament) -> [u8; 3] {
    let [red, green, blue, _] = filament.colour;
    [red, green, blue]
}

pub fn label(filament: &Filament) -> String {
    match &filament.name {
        Some(name) => format!("{name} ({})", filament.material),
        None => filament.material.clone(),
    }
}

/// A square in a filament's colour, or a crossed one for none.
pub fn swatch(ui: &mut Ui, filament: Option<&Filament>, name: &str, picked: bool) -> Response {
    let (place, response) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, picked, name));
    let corners = CornerRadius::same(6);
    let painter = ui.painter();
    let fade = if enabled { 1.0 } else { 0.4 };
    match filament {
        Some(filament) => {
            let [red, green, blue] = rgb(filament);
            let colour = Color32::from_rgb(red, green, blue).gamma_multiply(fade);
            painter.rect_filled(place.shrink(2.0), corners, colour);
        }
        None => {
            let ends = [place.left_bottom(), place.right_top()];
            let inside = place.shrink(7.0);
            let ends = ends.map(|end| inside.clamp(end));
            let stroke = Stroke::new(1.5, theme::MUTED.gamma_multiply(fade));
            painter.line_segment(ends, stroke);
        }
    }
    let edge = if picked {
        Stroke::new(2.0, theme::ACCENT)
    } else if response.hovered() || response.has_focus() {
        Stroke::new(1.0, theme::TEXT)
    } else {
        Stroke::new(1.0, theme::BORDER)
    };
    painter.rect_stroke(place.shrink(1.0), corners, edge, StrokeKind::Inside);
    response.on_hover_text(name)
}

/// One of the filaments, or none.
pub fn pick_filament(
    ui: &mut Ui,
    filaments: &[Filament],
    picked: &mut Option<u32>,
    none: &str,
) -> bool {
    let before = *picked;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for filament in filaments {
            let on = *picked == Some(filament.id);
            if swatch(ui, Some(filament), &label(filament), on).clicked() {
                *picked = Some(filament.id);
            }
        }
        if swatch(ui, None, none, picked.is_none()).clicked() {
            *picked = None;
        }
    });
    *picked != before
}

/// What the user wants to do with filaments.
pub enum Wish {
    Do(Edit),
    Open(Start),
    /// Shows the dialog.
    Change(Rows),
}

/// The card in the side panel. Picking a filament gives it to the picked objects.
pub fn show_card(ui: &mut Ui, scene: &Scene<i64>, selected: &[u32]) -> Option<Wish> {
    let chosen: Vec<&Object<i64>> = {
        let objects = scene.objects.iter();
        objects
            .filter(|object| selected.contains(&object.id))
            .collect()
    };
    let mut wish = None;
    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.strong("Filament");
            if ui.button("Change filaments").clicked() {
                wish = Some(Wish::Change(Rows::new(scene)));
            }
        });
        // Several parts can have different ones. Then none of them is marked.
        let first = chosen.first().map(|object| object.filament);
        let all = chosen.iter().all(|object| Some(object.filament) == first);
        let now = first.filter(|_| all);
        ui.add_enabled_ui(!chosen.is_empty(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for filament in scene.filaments.iter().map(Some).chain([None]) {
                    let id = filament.map(|filament| filament.id);
                    let name = filament.map_or("Not chosen yet".to_owned(), label);
                    let picked = now == Some(id);
                    if swatch(ui, filament, &name, picked).clicked() && !picked {
                        wish = Some(Wish::Do(Edit::Assign {
                            objects: selected.to_vec(),
                            filament: id,
                        }));
                    }
                }
            });
        });
        // All three don't fit in one row, and they mustn't make the card wider than the others.
        ui.horizontal_wrapped(|ui| {
            let possible = starts(scene, selected);
            for name in [PAINT, MATCH, FROM_PICTURE] {
                let item = possible.iter().find(|item| item.name == name);
                // The last one only matters to parts that came with a picture.
                if item.is_none() && name == FROM_PICTURE {
                    continue;
                }
                let button = eframe::egui::Button::new(name);
                if ui.add_enabled(item.is_some(), button).clicked()
                    && let Some(item) = item
                {
                    wish = Some(Wish::Open((item.make)()));
                }
            }
        });
    });
    wish
}

/// What's in the dialog.
pub struct Rows {
    rows: Vec<Row>,
    /// Why it couldn't be saved.
    problem: Option<String>,
}

impl Rows {
    pub fn new(scene: &Scene<i64>) -> Self {
        Self {
            rows: rows(scene),
            problem: None,
        }
    }
}

/// A filament in the dialog.
struct Row {
    /// `None` for a new one.
    old: Option<Filament>,
    colour: [u8; 3],
    material: String,
    name: String,
    used: bool,
    removed: bool,
}

fn rows(scene: &Scene<i64>) -> Vec<Row> {
    let used = |id: u32| {
        scene.objects.iter().any(|object| {
            object.filament == Some(id) || object.face_filaments.values().any(|used| *used == id)
        })
    };
    let row = |filament: &Filament| Row {
        colour: rgb(filament),
        material: filament.material.clone(),
        name: filament.name.clone().unwrap_or_default(),
        used: used(filament.id),
        removed: false,
        old: Some(filament.clone()),
    };
    scene.filaments.iter().map(row).collect()
}

/// A colour that's easy to tell from the others.
fn next_colour(rows: &[Row]) -> [u8; 3] {
    const COLOURS: [[u8; 3]; 10] = [
        [0xF2, 0xF2, 0xEE],
        [0x1C, 0x1E, 0x20],
        [0xD6, 0x2D, 0x2D],
        [0x1F, 0x6F, 0xD0],
        [0x2B, 0xA8, 0x4A],
        [0xF4, 0xC4, 0x30],
        [0xEE, 0x7B, 0x22],
        [0x7B, 0x4F, 0xBE],
        [0xE8, 0x7B, 0xB0],
        [0x8A, 0x5A, 0x33],
    ];
    let away = |colour: &[u8; 3]| {
        let distance = |row: &Row| -> i32 {
            let parts = colour.iter().zip(row.colour);
            parts
                .map(|(a, b)| (i32::from(*a) - i32::from(b)).pow(2))
                .sum()
        };
        rows.iter().map(distance).min().unwrap_or(0)
    };
    COLOURS.into_iter().max_by_key(away).unwrap_or(COLOURS[0])
}

/// What saving the dialog does, or `None` if nothing changed.
fn changes(rows: &[Row]) -> Option<Edit> {
    let mut edits = Vec::new();
    for row in rows {
        let [red, green, blue] = row.colour;
        let (material, name) = (row.material.trim().to_owned(), row.name.trim());
        let name = (!name.is_empty()).then(|| name.to_owned());
        let colour = [red, green, blue, 255];
        match &row.old {
            Some(old) if row.removed => edits.push(Edit::RemoveFilament { filament: old.id }),
            Some(old) => {
                let filament = Filament {
                    id: old.id,
                    material,
                    name,
                    colour,
                };
                if (&filament.material, &filament.name, rgb(&filament))
                    != (&old.material, &old.name, rgb(old))
                {
                    edits.push(Edit::ChangeFilament { filament });
                }
            }
            None if row.removed => {}
            None => edits.push(Edit::AddFilament {
                material,
                name,
                colour,
            }),
        }
    }
    match edits.len() {
        0 => None,
        1 => edits.pop(),
        _ => Some(Edit::Several { edits }),
    }
}

/// Returns the edit to do, and whether to close the dialog. `try_it` says what's wrong with an
/// edit. Then the dialog stays open, so nothing has to be typed again.
pub fn show_dialog(
    ui: &mut Ui,
    Rows { rows, problem }: &mut Rows,
    try_it: &dyn Fn(&Edit) -> Result<Scene<i64>, EditError>,
) -> (Option<Edit>, bool) {
    ui.set_width(560.0);
    ui.strong("Filaments");
    ui.weak("What this project is printed with. Changing one changes it everywhere it's used.");
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (number, row) in rows.iter_mut().enumerate() {
            if row.removed {
                continue;
            }
            let number = number + 1;
            ui.horizontal(|ui| {
                ui.color_edit_button_srgb(&mut row.colour);
                let text = |ui: &mut Ui, value: &mut String, name: &str, hint: &str, width| {
                    let edit = TextEdit::singleline(value).char_limit(120).hint_text(hint);
                    let response = ui.add(edit.desired_width(width));
                    let info =
                        || WidgetInfo::labeled(Role::TextInput, true, format!("{name} {number}"));
                    response.widget_info(info);
                };
                text(ui, &mut row.material, "Material", "Material", 110.0);
                ui.menu_button("Pick", |ui| {
                    for material in MATERIALS {
                        if ui.button(material).clicked() {
                            row.material = material.to_owned();
                        }
                    }
                });
                text(ui, &mut row.name, "Name", "Name, if you like", 190.0);
                let remove = format!("Remove filament {number}");
                ui.add_enabled_ui(!row.used, |ui| {
                    if theme::named_button(ui, "Remove", &remove) {
                        row.removed = true;
                    }
                })
                .response
                .on_disabled_hover_text("Something still uses it.");
            });
        }
    });
    if ui.button("Add filament").clicked() {
        rows.push(Row {
            old: None,
            colour: next_colour(rows),
            material: "PLA".to_owned(),
            name: String::new(),
            used: false,
            removed: false,
        });
    }
    ui.separator();
    if let Some(problem) = problem {
        ui.colored_label(theme::ERROR, problem.as_str());
    }
    let mut result = (None, false);
    ui.horizontal(|ui| {
        if main_button(ui, "Save").clicked() {
            let edit = changes(rows);
            let tried = edit.as_ref().map_or(Ok(()), |edit| try_it(edit).map(drop));
            *problem = tried.err().map(|error| error.to_string());
            if problem.is_none() {
                result = (edit, true);
            }
        }
        result.1 |= ui.button("Close").clicked();
    });
    result
}
