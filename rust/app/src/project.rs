//! One project: what's in it, and what importing it changed.

use crate::{
    Go,
    engine::Engine,
    text::count,
    theme::{self, chip},
};
use eframe::egui::{Grid, RichText, Ui};
use studio_core::{Error, Project, ProjectId};
use studio_mesh::{Report, Status};
use studio_scene::Scene;

pub struct ProjectPage {
    id: ProjectId,
    changes: u64,
    loaded: Option<Result<(Project, Scene<i64>), String>>,
}

impl ProjectPage {
    pub fn new(id: ProjectId) -> Self {
        Self {
            id,
            changes: 0,
            loaded: None,
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        let changes = engine.changes();
        if self.loaded.is_none() || self.changes != changes {
            self.changes = changes;
            self.loaded = Some(load(engine, self.id).map_err(|error| error.to_string()));
        }
        let back = ui.button("Back to library").clicked();
        match self.loaded.as_ref()? {
            Ok((project, scene)) => show_project(ui, project, scene),
            Err(problem) => {
                ui.colored_label(theme::ERROR, problem);
            }
        }
        back.then_some(Go::Library)
    }
}

fn load(engine: &Engine, id: ProjectId) -> Result<(Project, Scene<i64>), Error> {
    let project = engine.store.project(id)?;
    let scene = engine.store.revision(id, project.current_revision)?.scene;
    let scene: Scene<i64> = serde_json::from_value(scene)?;
    // Only its own fixed wording, so it's safe to show and save.
    scene
        .check()
        .map_err(|error| Error::Job(error.to_string()))?;
    Ok((project, scene))
}

fn show_project(ui: &mut Ui, project: &Project, scene: &Scene<i64>) {
    ui.heading(&project.title);
    ui.horizontal_wrapped(|ui| {
        ui.weak(format!("Version {}", project.current_revision));
        if let Some(collection) = &project.collection {
            ui.weak(collection);
        }
        for tag in &project.tags {
            chip(ui, tag);
        }
    });
    ui.add_space(6.0);

    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.strong(match scene.objects.len() {
            0 => "Nothing on the plates yet".to_owned(),
            1 => "1 object".to_owned(),
            objects => format!("{objects} objects"),
        });
        if scene.objects.is_empty() {
            return;
        }
        let table = Grid::new("objects")
            .num_columns(5)
            .spacing([26.0, 8.0])
            .striped(true);
        table.show(ui, |ui| {
            for heading in ["Name", "Size (mm)", "Triangles", "Volume", "Shape"] {
                ui.small(RichText::new(heading).weak());
            }
            ui.end_row();
            for object in &scene.objects {
                let mut name: String = object.name.chars().take(48).collect();
                if name.len() < object.name.len() {
                    name.push('…');
                }
                ui.label(name).on_hover_text(&object.name);
                let [x, y, z] = object.bounds.size();
                ui.label(format!("{x:.1} × {y:.1} × {z:.1}"));
                ui.label(count(object.report.triangles));
                ui.label(match object.report.volume {
                    Some(volume) => format!("{:.2} cm³", volume / 1000.0),
                    None => "Unknown".to_owned(),
                });
                let (text, good) = shape(&object.report, object.solid.is_some());
                let colour = if good { theme::TEXT } else { theme::WARNING };
                ui.colored_label(colour, text);
                ui.end_row();
            }
        });
        ui.weak("Volumes are for the model before any scaling on the plate.");
    });

    for import in &scene.imports {
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.strong(format!("From {}", import.file_name));
            for finding in &import.findings {
                let colour = match finding.status {
                    Status::Unsupported => theme::WARNING,
                    Status::Retained | Status::Transformed => theme::TEXT,
                };
                ui.colored_label(colour, format!("• {}", finding.detail));
            }
            if !import.unread_parts.is_empty() {
                let parts = import.unread_parts.len();
                let text = format!(
                    "• {} parts of the file weren't read. They stay in the original.",
                    count(parts)
                );
                ui.colored_label(theme::WARNING, text);
            }
            if !import.settings.is_empty() {
                ui.weak(
                    "The file suggests print settings. Studio keeps them but doesn't use them.",
                );
            }
        });
    }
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
