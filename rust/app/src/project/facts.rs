//! The list of objects, and the facts about them.

use super::{
    BED,
    boxes::{is_rounding, length},
    on_plate, short,
};
use crate::{text::count, theme};
use eframe::egui::{Align, Grid, Id, Layout, Ui};
use studio_edit::Edit;
use studio_mesh::{Bounds, Report, Status};
use studio_scene::{Import, Object, Plate, Scene};

pub fn show_list(ui: &mut Ui, scene: &Scene<i64>, plate: &Plate, selected: &mut Vec<u32>) {
    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.strong(match plate.objects.len() {
            0 => "No objects".to_owned(),
            1 => "1 object".to_owned(),
            objects => format!("{objects} objects"),
        });
        for object in on_plate(scene, plate) {
            let chosen = selected.contains(&object.id);
            let wide = Layout::top_down_justified(Align::Min);
            let name = short(&object.name, 30);
            let row = ui.with_layout(wide, |ui| ui.selectable_label(chosen, name));
            let row = row.inner.on_hover_text(&object.name);
            if !row.clicked() {
                continue;
            }
            let add = ui.input(|input| input.modifiers.shift || input.modifiers.command);
            match (chosen, add) {
                (true, true) => selected.retain(|id| *id != object.id),
                (true, false) if selected.len() == 1 => selected.clear(),
                (false, true) => selected.push(object.id),
                (_, false) => *selected = vec![object.id],
            }
        }
    });
}

/// Returns what to do, if the user asked for something.
pub fn show_object(ui: &mut Ui, scene: &Scene<i64>, id: u32) -> Option<Edit> {
    let object = scene.objects.iter().find(|object| object.id == id)?;
    let mut edit = None;
    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let facts = Grid::new("facts").num_columns(2).spacing([14.0, 2.0]);
        facts.min_row_height(18.0).show(ui, |ui| {
            let mut fact = |name: &str, value: String| {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            };
            let [x, y, z] = object.bounds.size();
            fact("Size", format!("{x:.1} × {y:.1} × {z:.1} mm"));
            fact("Triangles", count(object.report.triangles));
            if let Some(volume) = object.report.volume {
                // Stretching an object changes how much space it takes up.
                let volume = volume * object.transform.volume_factor() / 1000.0;
                fact("Volume", format!("{volume:.2} cm³"));
            }
            let filament = object.filament.and_then(|id| {
                let mut filaments = scene.filaments.iter();
                filaments.find(|filament| filament.id == id)
            });
            if let Some(filament) = filament {
                let name = filament.name.as_ref().unwrap_or(&filament.material);
                fact("Filament", short(name, 26));
            }
        });
        let (text, good) = shape(&object.report, object.solid.is_some());
        ui.colored_label(if good { theme::TEXT } else { theme::WARNING }, text);
        for (problem, _) in off_the_bed(&object.bounds) {
            ui.colored_label(theme::WARNING, problem);
        }
        if !object.printable {
            ui.colored_label(theme::WARNING, "This part won't be printed.");
        }
        if !object.lost_paint.is_empty() {
            let triangles = count(object.lost_paint.total());
            let text = format!("Paint on {triangles} triangles was lost when its shape changed.");
            ui.colored_label(theme::WARNING, text);
            if ui.button("That's fine").clicked() {
                edit = Some(Edit::ForgetLostPaint { objects: vec![id] });
            }
        }
        if object.size_unknown {
            edit = show_size(ui, scene, object).or(edit.take());
        }
        if !object.vendor_paint.is_empty() {
            ui.weak("Another slicer's painting is kept, but Studio can't show it.");
        }
    });
    edit
}

/// Asks how large something generated should be. Everything from the same file changes together.
fn show_size(ui: &mut Ui, scene: &Scene<i64>, object: &Object<i64>) -> Option<Edit> {
    let same = |other: &&Object<i64>| other.size_unknown && other.import == object.import;
    let parts: Vec<_> = scene.objects.iter().filter(same).collect();
    let bounds = parts.iter().map(|part| part.bounds);
    let bounds = bounds.reduce(|a, b| a.with(&b))?;
    let high = bounds.size()[2];
    ui.colored_label(
        theme::WARNING,
        "This was generated, so its size doesn't mean anything yet.",
    );
    let known = Id::unique(("height", object.id));
    let kept = ui.data(|data| data.get_temp::<f64>(known));
    let mut wanted = kept.unwrap_or((high * 10.0).round() / 10.0);
    length(ui, "How high it should be", &mut wanted);
    ui.data_mut(|data| data.insert_temp(known, wanted));
    if !ui.button("Use this size").clicked() {
        return None;
    }
    let objects: Vec<_> = parts.iter().map(|part| part.id).collect();
    let mut edits = Vec::new();
    if !is_rounding(wanted, high) && high > 0.0 {
        let middle = |axis: usize| f64::midpoint(bounds.min[axis], bounds.max[axis]);
        edits.push(Edit::Scale {
            objects: objects.clone(),
            factors: [wanted / high; 3],
            around: Some([middle(0), middle(1), bounds.min[2]]),
        });
    }
    // Where it was doesn't mean anything either.
    edits.push(Edit::DropToBed {
        objects: objects.clone(),
        together: true,
    });
    edits.push(Edit::Centre {
        objects: objects.clone(),
        at: [BED / 2.0; 2],
    });
    edits.push(Edit::AcceptSize { objects });
    Some(Edit::Several { edits })
}

/// Why something at this place can't be printed as it is, and what helps.
pub fn off_the_bed(bounds: &Bounds) -> impl Iterator<Item = (&'static str, &'static str)> {
    const ROOM: f64 = 0.01;
    let Bounds { min, max } = *bounds;
    let beside = |axis: usize| min[axis] < -ROOM || max[axis] > BED + ROOM;
    [
        (
            min[2] < -ROOM,
            "Part of it is below the bed.",
            "Drop to bed puts it on top.",
        ),
        (
            beside(0) || beside(1),
            "It isn't completely over the bed.",
            "Move it. Arrange puts everything on the bed.",
        ),
        (
            max[2] > BED + ROOM,
            "It's higher than the printer can print.",
            "Lay it down, make it smaller, or cut it in pieces.",
        ),
    ]
    .into_iter()
    .filter_map(|(wrong, text, advice)| wrong.then_some((text, advice)))
}

pub fn show_import(ui: &mut Ui, import: &Import<i64>) {
    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.strong(format!("From {}", short(&import.file_name, 60)));
        for finding in &import.findings {
            let colour = match finding.status {
                Status::Unsupported => theme::WARNING,
                Status::Retained | Status::Transformed => theme::TEXT,
            };
            ui.colored_label(colour, format!("• {}", finding.detail));
        }
        if !import.unread_parts.is_empty() {
            let text = format!(
                "• {} parts of the file weren't read. They stay in the original.",
                count(import.unread_parts.len())
            );
            ui.colored_label(theme::WARNING, text);
        }
        if !import.settings.is_empty() {
            ui.weak("The file suggests print settings. Studio keeps them but doesn't use them.");
        }
    });
}

/// What's wrong with a shape, if anything, and whether it's fine.
fn shape(report: &Report, solid: bool) -> (&'static str, bool) {
    match report {
        _ if solid => ("Exact CAD solid", true),
        Report {
            volume: Some(_), ..
        } => ("Closed", true),
        Report {
            boundary_edges: 1..,
            ..
        } => ("Has holes", false),
        Report {
            non_manifold_edges: 1..,
            ..
        } => ("Surfaces cross or join badly", false),
        Report {
            degenerate: 1.., ..
        } => ("Has empty triangles", false),
        Report {
            winding_consistent: false,
            ..
        } => ("Some faces point the wrong way", false),
        _ => ("Inside out", false),
    }
}
