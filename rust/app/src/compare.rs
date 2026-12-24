//! Two versions of a project next to each other, and what's different.

use crate::{
    Go,
    engine::{Engine, Working},
    project::{items_of, plate_name},
    shapes::Shapes,
    text::{length, plain, plural},
    theme::{self, named_button},
    view::{Camera, Drag, View},
};
use eframe::{
    egui::{Align, Label, Layout, RichText, ScrollArea, Ui, vec2},
    egui_wgpu::RenderState,
};
use studio_core::{Error, ProjectId};
use studio_mesh::Bounds;
use studio_scene::{Change, Difference, Scene, What, compare};

/// How high the list of differences is.
const LIST: f32 = 190.0;

pub struct ComparePage {
    id: ProjectId,
    /// The earlier one first.
    versions: [i64; 2],
    loaded: Option<Result<Loaded, String>>,
    shapes: Shapes,
    loading: Option<Working<Shapes>>,
    /// `None` if this computer can't draw in 3D.
    views: Option<[View; 2]>,
    /// What both look from.
    camera: Option<Camera>,
    /// The plate that's in the views.
    shown: Option<String>,
    plate: String,
    /// The part that the user picked from the list.
    picked: Option<u32>,
    problem: Option<String>,
}

struct Loaded {
    title: String,
    scenes: [Scene<i64>; 2],
    now: i64,
    differences: Vec<Difference>,
}

fn load(engine: &Engine, id: ProjectId, versions: [i64; 2]) -> Result<Loaded, Error> {
    let project = engine.store.project(id)?;
    let read = |version: i64| -> Result<Scene<i64>, Error> {
        let scene = engine.store.revision(id, version)?.scene;
        Ok(serde_json::from_value(scene)?)
    };
    let scenes = [read(versions[0])?, read(versions[1])?];
    Ok(Loaded {
        title: project.title,
        differences: compare(&scenes[0], &scenes[1]),
        now: project.current_revision,
        scenes,
    })
}

impl ComparePage {
    pub fn new(id: ProjectId, versions: [i64; 2], graphics: Option<RenderState>) -> Self {
        let views = graphics.map(|graphics| [(); 2].map(|()| View::new(graphics.clone())));
        Self {
            id,
            versions,
            loaded: None,
            shapes: Shapes::default(),
            loading: None,
            views,
            camera: None,
            shown: None,
            plate: String::new(),
            picked: None,
            problem: None,
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        self.load(engine);
        let mut go = None;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                go = Some(Go::Back);
            }
            if let Some(Ok(loaded)) = &self.loaded {
                ui.heading(&loaded.title);
            }
        });
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::ERROR, problem);
        }
        match self.loaded.take() {
            Some(Ok(loaded)) => {
                self.show_plates(ui, &loaded);
                self.show_views(ui, &loaded);
                self.show_list(ui, &loaded);
                self.loaded = Some(Ok(loaded));
            }
            Some(Err(problem)) => {
                ui.colored_label(theme::ERROR, &problem);
                self.loaded = Some(Err(problem));
            }
            None => {}
        }
        go
    }

    fn load(&mut self, engine: &Engine) {
        if self.loaded.is_none() {
            let loaded = load(engine, self.id, self.versions).map_err(|error| error.to_string());
            if let Ok(Loaded {
                scenes,
                differences,
                ..
            }) = &loaded
            {
                let mut missing = self.shapes.missing(&scenes[0]);
                missing.extend(self.shapes.missing(&scenes[1]));
                self.loading = Some(engine.load_shapes(missing));
                // Where there's something to see.
                let plates = scenes.iter().rev().flat_map(|scene| &scene.plates);
                let differs = |id: &u32| differences.iter().any(|one| one.object == *id);
                let found = plates
                    .clone()
                    .find(|plate| plate.objects.iter().any(differs));
                let any = found.or(plates.clone().next());
                self.plate = any.map_or_else(String::new, |plate| plate.id.clone());
            }
            self.loaded = Some(loaded);
        }
        match self.loading.as_ref().and_then(Working::answer) {
            None => {}
            Some(Ok(shapes)) => {
                self.shapes.add(shapes);
                self.loading = None;
            }
            Some(Err(problem)) => {
                self.problem = Some(problem);
                self.loading = None;
            }
        }
    }

    /// The plates of both, if there's more than one.
    fn show_plates(&mut self, ui: &mut Ui, loaded: &Loaded) {
        let mut all: Vec<(&str, String)> = Vec::new();
        for scene in loaded.scenes.iter().rev() {
            for (position, plate) in scene.plates.iter().enumerate() {
                if all.iter().all(|(id, _)| *id != plate.id) {
                    all.push((&plate.id, plate_name(plate, position)));
                }
            }
        }
        if all.len() < 2 {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (id, name) in all {
                let here = id == self.plate;
                if ui.selectable_label(here, name).clicked() && !here {
                    (self.plate, self.picked) = (id.to_owned(), None);
                }
            }
        });
    }

    fn show_views(&mut self, ui: &mut Ui, loaded: &Loaded) {
        let gap = ui.spacing().item_spacing.x;
        let wide = (ui.available_width() - gap) / 2.0;
        let high = (ui.available_height() - LIST - 34.0).max(160.0);
        let size = vec2(wide, high);
        ui.horizontal(|ui| {
            for version in self.versions {
                let layout = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(vec2(wide, 26.0), layout, |ui| {
                    ui.set_width(wide);
                    ui.strong(format!("Version {version}"));
                    if version == loaded.now {
                        ui.weak("the one you have now");
                    }
                    if self.loading.is_some() {
                        ui.spinner();
                    }
                });
            }
        });
        let Some(views) = &mut self.views else {
            ui.label("This computer can't show models in 3D.");
            return;
        };
        if self.loading.is_none() && self.shown.as_ref() != Some(&self.plate) {
            let mut all: Option<Bounds> = None;
            for (view, scene) in views.iter_mut().zip(&loaded.scenes) {
                let there = scene.plates.iter().any(|plate| plate.id == self.plate);
                let items = if there {
                    items_of(scene, &self.plate, &self.shapes)
                } else {
                    Vec::new()
                };
                let boxes = items.iter().map(|item| item.bounds).chain(all);
                all = boxes.reduce(|a, b| a.with(&b));
                view.show_items(items, false);
            }
            self.shown = Some(self.plate.clone());
            let aspect = f64::from(size.x / size.y);
            self.camera = Some(all.map_or_else(Camera::bed, |all| Camera::around(&all, aspect)));
        }
        if let Some(camera) = self.camera {
            views.iter_mut().for_each(|view| view.set_camera(camera));
        }
        let differences = loaded.differences.iter().map(|one| one.object);
        let bright: Vec<u32> = match self.picked {
            Some(id) => vec![id],
            None => differences.collect(),
        };
        ui.horizontal(|ui| {
            for view in views.iter_mut() {
                view.show(ui, size, &bright, Drag::Turn, &[]);
            }
        });
        // Turning one turns the other.
        let mut turned = views.iter().map(View::camera);
        let turned = turned.find(|camera| Some(*camera) != self.camera);
        if turned.is_some() {
            self.camera = turned;
            ui.ctx().request_repaint();
        }
    }

    fn show_list(&mut self, ui: &mut Ui, loaded: &Loaded) {
        ui.add_space(4.0);
        if loaded.differences.is_empty() {
            ui.strong("Every part is the same.");
            return;
        }
        let parts = plural(loaded.differences.len(), "part");
        ui.strong(format!("What's different, in {parts}"));
        let list = ScrollArea::vertical().auto_shrink(false);
        list.show(ui, |ui| {
            for one in &loaded.differences {
                ui.horizontal(|ui| {
                    let size = vec2(180.0, 22.0);
                    let layout = Layout::left_to_right(Align::Center);
                    ui.allocate_ui_with_layout(size, layout, |ui| {
                        ui.set_width(size.x);
                        ui.add(Label::new(RichText::new(&one.name).strong()).truncate());
                    });
                    if named_button(ui, "Show it", &format!("Show {}", one.name)) {
                        self.show_part(loaded, one.object);
                    }
                    ui.add(Label::new(describe(loaded, one)).wrap());
                });
            }
        });
    }

    /// Turns both views to a part.
    fn show_part(&mut self, loaded: &Loaded, id: u32) {
        self.picked = Some(id);
        let mut place: Option<Bounds> = None;
        for scene in &loaded.scenes {
            let object = scene.objects.iter().find(|object| object.id == id);
            place = object
                .map(|object| object.bounds)
                .into_iter()
                .chain(place)
                .reduce(|a, b| a.with(&b));
            let mut plates = scene.plates.iter();
            if let Some(plate) = plates.find(|plate| plate.objects.contains(&id)) {
                self.plate.clone_from(&plate.id);
            }
        }
        if self.shown.as_ref() == Some(&self.plate)
            && let (Some(camera), Some(place)) = (self.camera, place)
        {
            self.camera = Some(camera.close_to(&place));
        }
    }
}

fn describe(loaded: &Loaded, one: &Difference) -> String {
    let changes = match &one.what {
        What::New => return "It's new.".to_owned(),
        What::Gone => return "It's gone.".to_owned(),
        What::Changed(changes) => changes,
    };
    let [before, after] = &loaded.scenes;
    let size = |size: &[f64; 3]| {
        let sides = size.map(|side| plain((side * 100.0).round() / 100.0));
        format!("{} mm", sides.join(" × "))
    };
    let filament = |scene: &Scene<i64>, id: &Option<u32>| {
        let Some(id) = id else {
            return ("none".to_owned(), None);
        };
        let found = scene.filaments.iter().find(|filament| filament.id == *id);
        let label = found.map_or("another one".to_owned(), crate::project::filament_label);
        (label, found.map(|filament| filament.colour))
    };
    let plate = |scene: &Scene<i64>, id: &str| {
        let at = scene.plates.iter().position(|plate| plate.id == id);
        at.map_or("another plate".to_owned(), |at| {
            plate_name(&scene.plates[at], at)
        })
    };
    let said = changes.iter().map(|change| match change {
        Change::Name(name) => format!("It was called {name}."),
        Change::Shape([old, new]) if old == new => "It has another shape.".to_owned(),
        Change::Shape([old, new]) => {
            let (old, new) = (plural(*old, "triangle"), plural(*new, "triangle"));
            format!("It has another shape, with {new} instead of {old}.")
        }
        Change::Turned => "It's turned, resized or mirrored.".to_owned(),
        Change::Size([old, new]) => {
            format!("It takes up {} instead of {}.", size(new), size(old))
        }
        Change::Moved(by) => {
            let far = by.iter().map(|side| side * side).sum::<f64>().sqrt();
            format!("Its middle moved by {}.", length(far, 2))
        }
        Change::Plate([old, new]) => {
            format!(
                "It's on {} instead of {}.",
                plate(after, new),
                plate(before, old)
            )
        }
        Change::Filament([old, new]) => match (filament(before, old), filament(after, new)) {
            (old, new) if old == new => "It has another filament of the same kind.".to_owned(),
            ((old, _), (new, _)) if old == new => "Its filament has another colour.".to_owned(),
            ((old, _), (new, _)) => format!("Its filament is {new} instead of {old}."),
        },
        Change::Paint => "It's painted differently.".to_owned(),
        Change::Use => "It prints differently.".to_owned(),
    });
    said.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_scene::Filament;

    #[test]
    fn a_filament_is_told_apart_from_the_one_before() {
        let filament = |id, name: Option<&str>, blue| Filament {
            id,
            material: "PLA".to_owned(),
            name: name.map(str::to_owned),
            colour: [0, 0, blue, 255],
        };
        let said = |old: Filament, new: Filament| {
            let [mut before, mut after] = [(); 2].map(|()| Scene::<i64>::blank());
            let change = Change::Filament([Some(old.id), Some(new.id)]);
            (before.filaments, after.filaments) = (vec![old], vec![new]);
            let loaded = Loaded {
                title: String::new(),
                scenes: [before, after],
                now: 2,
                differences: Vec::new(),
            };
            let one = Difference {
                object: 1,
                name: String::new(),
                what: What::Changed(vec![change]),
            };
            describe(&loaded, &one)
        };
        let sky = || filament(1, Some("Sky"), 200);
        assert_eq!(
            said(filament(1, None, 0), sky()),
            "Its filament is Sky (PLA) instead of PLA."
        );
        assert_eq!(
            said(filament(1, Some("Sky"), 90), sky()),
            "Its filament has another colour."
        );
        assert_eq!(
            said(filament(2, Some("Sky"), 200), sky()),
            "It has another filament of the same kind."
        );
    }
}
