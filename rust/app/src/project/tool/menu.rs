//! The menus that tools start from.

use super::{Form, Part, blocks::Text, cuts, mend};
use crate::project::Files;
use eframe::egui::{Button, Ui};
use studio_edit::How;
use studio_export::Export;
use studio_scene::{Base, Plate, Scene};

/// What was picked from a menu.
pub enum Start {
    Tool(Box<dyn Form>),
    /// Asks for a file first. `onto` is the object to put it on.
    Picture {
        onto: Option<u32>,
    },
}

impl Start {
    pub fn tool(form: impl Form + 'static) -> Self {
        Self::Tool(Box::new(form))
    }
}

/// Everything that can be added to a plate.
pub fn show_add(ui: &mut Ui) -> Option<Start> {
    let mut start = None;
    ui.menu_button("Add", |ui| {
        for base in Base::all() {
            if ui.button(base.name()).clicked() {
                start = Some(Start::tool(Part::new(base)));
            }
        }
        ui.separator();
        if ui.button("Text").clicked() {
            start = Some(Start::tool(Text::new(None)));
        }
        if ui.button("Picture…").clicked() {
            start = Some(Start::Picture { onto: None });
        }
    });
    start
}

/// The ways to save something for other programs, or for Studio on another computer. Without picked
/// parts it's the whole plate.
pub fn show_export(
    ui: &mut Ui,
    scene: &Scene<i64>,
    plate: &Plate,
    selected: &[u32],
) -> Option<Files> {
    let mut export = None;
    ui.menu_button("Export", |ui| {
        let several = scene.plates.len() > 1;
        ui.add_enabled_ui(!plate.objects.is_empty(), |ui| {
            let about = "Everything, to open here again or in a slicer";
            let button = ui.button("This plate as 3MF").on_hover_text(about);
            if button.clicked() {
                let plate = Some(plate.id.clone());
                export = Some(Files::Export(Export::ThreeMf { plate }));
            }
        });
        if several {
            ui.add_enabled_ui(!scene.objects.is_empty(), |ui| {
                let about = "Other programs show the plates next to each other";
                let button = ui.button("All plates as 3MF").on_hover_text(about);
                if button.clicked() {
                    export = Some(Files::Export(Export::ThreeMf { plate: None }));
                }
            });
        }
        ui.separator();
        ui.add_enabled_ui(!plate.objects.is_empty(), |ui| {
            let (what, objects) = if selected.is_empty() {
                ("This plate", &plate.objects[..])
            } else {
                ("Picked parts", selected)
            };
            let mut offer = |name: &str, about: &str, make: &dyn Fn(Vec<u32>) -> Export| {
                let button = ui.button(format!("{what} as {name}")).on_hover_text(about);
                if button.clicked() {
                    export = Some(Files::Export(make(objects.to_vec())));
                }
            };
            offer("STL", "Only the shape, for any slicer", &|objects| {
                Export::Stl { objects }
            });
            offer("STEP", "Exact shapes, for CAD programs", &|objects| {
                Export::Step { objects }
            });
            offer("GLB", "With colours and pictures, to show it", &|objects| {
                Export::Glb { objects }
            });
        });
        ui.separator();
        let about = "With all its versions, to open it in Studio on another computer";
        let button = ui.button("The whole project").on_hover_text(about);
        if button.clicked() {
            export = Some(Files::Save);
        }
    });
    export
}

/// Everything that can be done to the shapes of the picked objects.
pub fn show_change(ui: &mut Ui, scene: &Scene<i64>, selected: &[u32]) -> Option<Start> {
    let mut start = None;
    let object = match selected {
        [id] => scene.objects.iter().find(|object| object.id == *id),
        _ => None,
    };
    ui.horizontal(|ui| {
        ui.menu_button("Change shape", |ui| {
            let mut offer = |ui: &mut Ui, name: &str, tool: &dyn Fn() -> Start| {
                if ui.add(Button::new(name)).clicked() {
                    start = Some(tool());
                }
            };
            let Some(object) = object else {
                for (name, how) in [
                    ("Join them", How::Join),
                    ("Cut one out of another", How::Subtract),
                    ("Keep only the overlap", How::Overlap),
                ] {
                    offer(ui, name, &|| {
                        Start::tool(mend::Together::new(selected.to_vec(), how))
                    });
                }
                return;
            };
            offer(ui, "Cut in two", &|| Start::tool(cuts::Cut::new(object)));
            offer(ui, "Drill a hole", &|| {
                Start::tool(cuts::Drill::new(object))
            });
            offer(ui, "Cut an opening", &|| {
                Start::tool(cuts::Opening::new(object))
            });
            offer(ui, "Add a base", &|| Start::tool(cuts::Foot::new(object)));
            offer(ui, "Put text on it", &|| {
                Start::tool(Text::new(Some(object)))
            });
            offer(ui, "Put a picture on it…", &|| Start::Picture {
                onto: Some(object.id),
            });
            ui.separator();
            offer(ui, "Split into pieces", &|| {
                Start::tool(mend::Split::new(object))
            });
            offer(ui, "Remove pieces", &|| {
                Start::tool(mend::Pieces::new(object))
            });
            offer(ui, "Repair", &|| Start::tool(mend::Fix::new(object)));
            offer(ui, "Simplify", &|| Start::tool(mend::Simplify::new(object)));
        });
        if let Some(part) = object.and_then(Part::change)
            && ui.button("Change dimensions").clicked()
        {
            start = Some(Start::tool(part));
        }
    });
    start
}
