//! Matching colours from a file to the filaments of the project.

use super::{Context, Form};
use crate::{
    project::filaments::{label, swatch},
    text::count,
};
use eframe::egui::{Role, Ui, WidgetInfo};
use std::{collections::BTreeSet, slice};
use studio_edit::{Edit, MAX_PALETTE};
use studio_scene::{Filament, Object, Scene};

/// Lets the user tick up to four filaments.
fn pick_some(ui: &mut Ui, filaments: &[Filament], picked: &mut Vec<u32>) {
    for filament in filaments {
        ui.horizontal(|ui| {
            let mut on = picked.contains(&filament.id);
            let full = !on && picked.len() >= MAX_PALETTE;
            ui.add_enabled_ui(!full, |ui| {
                let name = label(filament);
                let tick = ui.checkbox(&mut on, "");
                // Its name is next to it, where a screen reader wouldn't look.
                tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, !full, on, &name));
                if tick.on_hover_text("Up to four").changed() {
                    picked.retain(|id| *id != filament.id);
                    if on {
                        picked.push(filament.id);
                    }
                }
                if swatch(ui, Some(filament), &format!("Use {name}"), on).clicked() {
                    picked.retain(|id| *id != filament.id);
                    if !on {
                        picked.push(filament.id);
                    }
                }
                ui.label(name);
            });
        });
    }
}

fn used(scene: &Scene<i64>, objects: &[u32]) -> BTreeSet<u32> {
    let objects = scene.objects.iter().filter(|o| objects.contains(&o.id));
    let ids = objects.flat_map(|o| o.filament.iter().chain(o.face_filaments.values()).copied());
    ids.collect()
}

/// The filaments that are used already, then the others, up to four.
fn first_choice(scene: &Scene<i64>, objects: &[u32]) -> Vec<u32> {
    let used = used(scene, objects);
    let all = scene.filaments.iter().map(|filament| filament.id);
    let (now, more): (Vec<_>, Vec<_>) = all.partition(|id| used.contains(id));
    now.into_iter().chain(more).take(MAX_PALETTE).collect()
}

/// Brings parts down to a few filaments, by colour.
pub struct Match {
    objects: Vec<u32>,
    filaments: Vec<u32>,
    use_colours: bool,
    change_material: bool,
}

impl Match {
    pub fn new(scene: &Scene<i64>, objects: Vec<u32>) -> Self {
        Self {
            filaments: first_choice(scene, &objects),
            objects,
            use_colours: true,
            change_material: false,
        }
    }
}

impl Form for Match {
    fn title(&self) -> &str {
        "Match colours to filaments"
    }

    fn about_colours(&self) -> bool {
        true
    }

    fn objects(&self) -> &[u32] {
        &self.objects
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        if let many @ 2.. = self.objects.len() {
            ui.weak(format!("{} parts", count(many)));
        }
        ui.weak("Each colour gets the closest of these filaments.");
        pick_some(ui, &context.scene.filaments, &mut self.filaments);
        ui.checkbox(&mut self.use_colours, "Also match the file's own colours");
        ui.checkbox(&mut self.change_material, "Another material is fine too");
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        if self.filaments.is_empty() {
            return Err("Tick the filaments to use.".to_owned());
        }
        Ok(Edit::ReduceFilaments {
            objects: self.objects.clone(),
            filaments: self.filaments.clone(),
            use_colours: self.use_colours,
            change_material: self.change_material,
        })
    }
}

/// Paints a part from the picture on it.
pub struct FromPicture {
    object: u32,
    filaments: Vec<u32>,
}

impl FromPicture {
    pub fn new(scene: &Scene<i64>, object: &Object<i64>) -> Self {
        let mut filaments = first_choice(scene, &[object.id]);
        // They have to be one material.
        let family = |id: &u32| {
            let filament = scene.filaments.iter().find(|filament| filament.id == *id);
            filament.and_then(Filament::family)
        };
        let first = filaments.first().and_then(family);
        filaments.retain(|id| family(id) == first);
        Self {
            object: object.id,
            filaments,
        }
    }
}

impl Form for FromPicture {
    fn title(&self) -> &str {
        "Paint from its picture"
    }

    fn about_colours(&self) -> bool {
        true
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        ui.weak(
            "Each triangle gets the filament that's closest to the picture there. What's painted \
             already stays.",
        );
        pick_some(ui, &context.scene.filaments, &mut self.filaments);
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        if self.filaments.is_empty() {
            return Err("Tick the filaments to use.".to_owned());
        }
        Ok(Edit::PaintFromPicture {
            object: self.object,
            filaments: self.filaments.clone(),
        })
    }
}
