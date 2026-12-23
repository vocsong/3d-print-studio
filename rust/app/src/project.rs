//! One project: its plates in 3D, and the facts about each object.

use crate::{
    Go,
    engine::{Engine, Loading, Meshes},
    text::count,
    theme::{self, chip},
    view::{Colours, Item, View},
};
use eframe::{
    egui::{Align, Grid, Layout, RichText, ScrollArea, TextStyle, Ui, vec2},
    egui_wgpu::RenderState,
};
use studio_core::{Error, Project, ProjectId};
use studio_mesh::{Report, Status};
use studio_scene::{Import, Object, Plate, Scene};

const SIDE: f32 = 270.0;

pub struct ProjectPage {
    id: ProjectId,
    changes: u64,
    loaded: Option<Result<Loaded, String>>,
    /// A position in the scene's plates.
    plate: usize,
    /// An object's id.
    selected: Option<u32>,
    /// `None` if this computer can't draw in 3D.
    view: Option<View>,
    shapes: Shapes,
}

struct Loaded {
    project: Project,
    scene: Scene<i64>,
}

enum Shapes {
    Waiting(Loading),
    /// The view doesn't show them yet.
    Ready(Meshes),
    Shown(Meshes),
    Failed(String),
}

impl ProjectPage {
    pub fn new(id: ProjectId, graphics: Option<RenderState>) -> Self {
        Self {
            id,
            changes: 0,
            loaded: None,
            plate: 0,
            selected: None,
            view: graphics.map(View::new),
            shapes: Shapes::Ready(Meshes::new()),
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        self.load(engine);
        let back = ui.button("Back to library").clicked();
        match &self.loaded {
            Some(Ok(_)) => {
                self.receive();
                self.show_project(ui);
            }
            Some(Err(problem)) => {
                ui.colored_label(theme::ERROR, problem);
            }
            None => {}
        }
        back.then_some(Go::Library)
    }

    /// Reads the project again if anything was saved.
    fn load(&mut self, engine: &Engine) {
        let changes = engine.changes();
        if self.loaded.is_some() && self.changes == changes {
            return;
        }
        self.changes = changes;
        let new = load(engine, self.id).map_err(|error| error.to_string());
        let same_scene = match (&self.loaded, &new) {
            (Some(Ok(old)), Ok(new)) => old.scene == new.scene,
            _ => false,
        };
        if let (Ok(new), false) = (&new, same_scene) {
            let objects = new.scene.objects.iter();
            self.shapes =
                Shapes::Waiting(engine.load_meshes(objects.map(|object| object.mesh).collect()));
            self.plate = self.plate.min(new.scene.plates.len() - 1);
            let exists = |id: &u32| new.scene.objects.iter().any(|object| object.id == *id);
            self.selected = self.selected.filter(exists);
        }
        self.loaded = Some(new);
    }

    /// Hands the meshes to the view once they're read.
    fn receive(&mut self) {
        if let Shapes::Waiting(loading) = &self.shapes {
            self.shapes = match loading.answer() {
                None => return,
                Some(Ok(meshes)) => Shapes::Ready(meshes),
                Some(Err(problem)) => {
                    // Better nothing than shapes that are no longer in the project.
                    if let Some(view) = &mut self.view {
                        view.show_items(Vec::new());
                    }
                    Shapes::Failed(problem)
                }
            };
        }
        let Some(Ok(Loaded { scene, .. })) = &self.loaded else {
            return;
        };
        if let Shapes::Ready(meshes) = &mut self.shapes {
            if let Some(view) = &mut self.view {
                let objects = on_plate(scene, &scene.plates[self.plate]);
                let items = objects.filter_map(|object| {
                    Some(Item {
                        id: object.id,
                        mesh: meshes.get(&object.mesh)?.clone(),
                        transform: object.transform,
                        bounds: object.bounds,
                        colours: Colours::new(object, scene),
                    })
                });
                view.show_items(items.collect());
            }
            self.shapes = Shapes::Shown(std::mem::take(meshes));
        }
    }

    fn show_project(&mut self, ui: &mut Ui) {
        let Some(Ok(Loaded { project, scene })) = &self.loaded else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.heading(&project.title);
            ui.weak(format!("Version {}", project.current_revision));
            if let Some(collection) = &project.collection {
                ui.weak(collection);
            }
            for tag in &project.tags {
                chip(ui, tag);
            }
        });

        let before = self.plate;
        if scene.plates.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (position, plate) in scene.plates.iter().enumerate() {
                    ui.selectable_value(&mut self.plate, position, plate_name(plate, position));
                }
            });
        }
        if self.plate != before {
            self.selected = None;
            if let Shapes::Shown(meshes) = &mut self.shapes {
                self.shapes = Shapes::Ready(std::mem::take(meshes));
                ui.ctx().request_repaint();
            }
        }

        let plate = &scene.plates[self.plate];
        let height = ui.available_height();
        let gap = ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            let middle = (ui.available_width() - SIDE - gap).max(200.0);
            let downward = Layout::top_down(Align::Min);
            ui.allocate_ui_with_layout(vec2(middle, height), downward, |ui| {
                show_view(ui, &mut self.view, &self.shapes, plate, &mut self.selected);
            });
            ui.allocate_ui_with_layout(vec2(SIDE, height), downward, |ui| {
                let side = ScrollArea::vertical().auto_shrink(false);
                side.show(ui, |ui| show_side(ui, scene, plate, &mut self.selected));
            });
        });
    }
}

fn load(engine: &Engine, id: ProjectId) -> Result<Loaded, Error> {
    let project = engine.store.project(id)?;
    let scene = engine.store.revision(id, project.current_revision)?.scene;
    let scene: Scene<i64> = serde_json::from_value(scene)?;
    // Only its own fixed wording, so it's safe to show and save.
    scene
        .check()
        .map_err(|error| Error::Job(error.to_string()))?;
    Ok(Loaded { project, scene })
}

fn on_plate<'a>(scene: &'a Scene<i64>, plate: &'a Plate) -> impl Iterator<Item = &'a Object<i64>> {
    let ids = plate.objects.iter();
    ids.filter_map(|id| scene.objects.iter().find(|object| object.id == *id))
}

fn plate_name(plate: &Plate, position: usize) -> String {
    match &plate.name {
        Some(name) => name.clone(),
        None => format!("Plate {}", position + 1),
    }
}

fn show_view(
    ui: &mut Ui,
    view: &mut Option<View>,
    shapes: &Shapes,
    plate: &Plate,
    selected: &mut Option<u32>,
) {
    let Some(view) = view else {
        theme::panel().show(ui, |ui| {
            ui.label(
                "This computer can't show models in 3D. You can still pick objects from the list.",
            );
        });
        return;
    };
    ui.horizontal(|ui| {
        view.show_tools(ui);
        match shapes {
            Shapes::Waiting(_) | Shapes::Ready(_) => {
                ui.spinner();
                ui.label("Reading the shapes…");
            }
            Shapes::Failed(problem) => {
                ui.colored_label(theme::ERROR, problem);
            }
            Shapes::Shown(_) if plate.objects.is_empty() => {
                ui.label("Nothing on this plate yet");
            }
            Shapes::Shown(_) => {}
        }
    });
    let hint = ui.text_style_height(&TextStyle::Small) + 10.0;
    let size = vec2(ui.available_width(), ui.available_height() - hint);
    if let Some(hit) = view.show(ui, size, *selected) {
        // While new shapes are being read, the view still shows the old ones.
        let there = |id: &u32| plate.objects.contains(id);
        *selected = hit.map(|hit| hit.object).filter(there);
    }
    ui.small(
        RichText::new("Drag to turn. Drag with the right button or Shift to slide. Scroll to zoom. The grid is 256 × 256 mm.")
            .weak(),
    );
}

fn show_side(ui: &mut Ui, scene: &Scene<i64>, plate: &Plate, selected: &mut Option<u32>) {
    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.strong(match plate.objects.len() {
            0 => "No objects".to_owned(),
            1 => "1 object".to_owned(),
            objects => format!("{objects} objects"),
        });
        for object in on_plate(scene, plate) {
            let chosen = *selected == Some(object.id);
            let wide = Layout::top_down_justified(Align::Min);
            let row = ui
                .with_layout(wide, |ui| ui.selectable_label(chosen, short(&object.name)))
                .inner;
            if row.on_hover_text(&object.name).clicked() {
                *selected = if chosen { None } else { Some(object.id) };
            }
        }
    });
    let object = scene
        .objects
        .iter()
        .find(|object| Some(object.id) == *selected);
    if let Some(object) = object {
        show_object(ui, scene, object);
    }
    for import in &scene.imports {
        show_import(ui, import);
    }
}

fn short(name: &str) -> String {
    let mut text: String = name.chars().take(28).collect();
    if text.len() < name.len() {
        text.push('…');
    }
    text
}

fn show_object(ui: &mut Ui, scene: &Scene<i64>, object: &Object<i64>) {
    theme::panel().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.strong(short(&object.name));
        let facts = Grid::new("facts").num_columns(2).spacing([14.0, 4.0]);
        facts.show(ui, |ui| {
            let mut fact = |name: &str, value: String| {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            };
            let [x, y, z] = object.bounds.size();
            fact("Size", format!("{x:.1} × {y:.1} × {z:.1} mm"));
            fact("Lowest point", format!("{:.2} mm", object.bounds.min[2]));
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
                fact("Filament", short(name));
            }
        });
        let (text, good) = shape(&object.report, object.solid.is_some());
        ui.colored_label(if good { theme::TEXT } else { theme::WARNING }, text);
        if !object.printable {
            ui.colored_label(theme::WARNING, "This part won't be printed.");
        }
        if object.texture.is_some() {
            ui.weak("It has a picture on it, which this view doesn't show yet.");
        }
        if !object.vendor_paint.is_empty() {
            ui.weak("Another slicer's painting is kept, but Studio can't show it.");
        }
    });
}

fn show_import(ui: &mut Ui, import: &Import<i64>) {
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
