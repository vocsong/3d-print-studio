//! Painting triangles by hand.

use super::{Context, Form};
use crate::{
    engine::Working,
    project::{
        boxes::{choice, number},
        filaments::{pick_filament, rgb},
    },
    text::count,
    view::{Dab, Hit, Layer, Mark},
};
use eframe::egui::{Key, KeyboardShortcut, Modifiers, Ui};
use std::{
    collections::{BTreeMap, HashSet},
    slice,
};
use studio_edit::{Edit, Paint, Stroke};
use studio_mesh::Surface;
use studio_scene::{Force, Object};

/// Which triangles the brush covers.
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Round,
    Smooth,
    Piece,
    One,
}

/// A triangle in one of the layers.
type Spot = (Layer, u32);

pub struct Brush {
    object: u32,
    layer: Layer,
    /// What each layer is painted with next. `None` takes paint off.
    filament: Option<u32>,
    guide: Option<Force>,
    reach: Reach,
    /// Across, in millimetres.
    size: f64,
    /// How far a smooth area may turn from one triangle to the next, in degrees.
    angle: f64,
    surface: Option<Surface>,
    looking: Option<Working<Surface>>,
    /// The newest paint on each triangle.
    painted: BTreeMap<Spot, Paint>,
    /// What each stroke covered, so it can be taken back.
    strokes: Vec<Vec<(Spot, Option<Paint>)>>,
    /// The last stroke isn't finished yet.
    down: bool,
    /// The areas and pieces in it. They don't have to be found again for each of their triangles.
    filled: HashSet<u32>,
    over: Option<Hit>,
}

impl Brush {
    pub fn new(object: &Object<i64>, filament: Option<u32>) -> Self {
        let size = object.bounds.size();
        let largest = size.into_iter().fold(0.0, f64::max);
        Self {
            object: object.id,
            layer: Layer::Filaments,
            filament,
            guide: Some(Force::Enforce),
            reach: Reach::Round,
            size: (largest / 12.0).clamp(0.5, 20.0).round().max(1.0),
            angle: 20.0,
            surface: None,
            looking: None,
            painted: BTreeMap::new(),
            strokes: Vec::new(),
            down: false,
            filled: HashSet::new(),
            over: None,
        }
    }

    /// Finds out which triangles touch. That takes a moment for a large mesh.
    fn look(&mut self, context: &Context<'_>) {
        if self.surface.is_some() {
            return;
        }
        if let Some(answer) = self.looking.as_ref().and_then(Working::answer) {
            self.looking = None;
            self.surface = answer.ok();
        } else if self.looking.is_none()
            && let Some(object) = context.object(self.object)
            && let Some(mesh) = context.shapes.meshes.get(&object.mesh)
        {
            let mesh = mesh.clone();
            let work = context
                .engine
                .work(false, move |_, _| Ok(Surface::new(mesh)));
            self.looking = Some(work);
        }
    }

    fn paint(&self) -> Paint {
        match (self.layer, self.filament, self.guide) {
            (Layer::Filaments, Some(id), _) => Paint::Filament(id),
            (Layer::Filaments, None, _) => Paint::NoFilament,
            (Layer::Supports, _, Some(force)) => Paint::Support(force),
            (Layer::Supports, _, None) => Paint::NoSupport,
            (Layer::Seams, _, Some(force)) => Paint::Seam(force),
            (Layer::Seams, _, None) => Paint::NoSeam,
        }
    }

    /// Paints what the brush covers on its way to a place.
    fn dab(&mut self, from: [f64; 3], hit: &Hit, context: &Context<'_>) {
        let (Some(surface), Some(object)) = (&self.surface, context.object(self.object)) else {
            return;
        };
        if hit.object != self.object {
            return;
        }
        if !self.down {
            self.strokes.push(Vec::new());
            self.filled.clear();
            self.down = true;
        }
        if self.filled.contains(&hit.triangle) {
            return;
        }
        let place = &object.transform;
        let covered = match self.reach {
            Reach::One => vec![hit.triangle],
            Reach::Piece => surface.piece(hit.triangle),
            Reach::Smooth => surface.smooth(hit.triangle, self.angle, place),
            Reach::Round => surface.swept(hit.triangle, [from, hit.point], self.size / 2.0, place),
        };
        if matches!(self.reach, Reach::Piece | Reach::Smooth) {
            self.filled.extend(&covered);
        }
        let paint = self.paint();
        let Some(stroke) = self.strokes.last_mut() else {
            return;
        };
        for triangle in covered {
            let spot = (self.layer, triangle);
            let before = self.painted.insert(spot, paint);
            if before != Some(paint) {
                stroke.push((spot, before));
            }
        }
    }

    /// Where the brush was a pixel earlier, if the surface goes on from there. It doesn't if that
    /// was the edge of something in front.
    fn came_from(&self, dab: &Dab, context: &Context<'_>) -> Option<[f64; 3]> {
        let (before, wide) = dab.before?;
        let ends = [before, dab.hit].map(|hit| (hit.triangle, hit.point));
        let place = context.object(self.object)?.transform;
        let goes_on = self.surface.as_ref()?.goes_on(ends, wide, &place);
        goes_on.then_some(before.point)
    }

    fn take_back(&mut self) {
        self.down = false;
        let stroke = self.strokes.pop().unwrap_or_default();
        for (spot, before) in stroke.into_iter().rev() {
            match before {
                Some(paint) => self.painted.insert(spot, paint),
                None => self.painted.remove(&spot),
            };
        }
    }
}

impl Form for Brush {
    fn title(&self) -> &str {
        "Paint"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        self.look(context);
        let layers = [
            (Layer::Filaments, "Filament"),
            (Layer::Supports, "Supports"),
            (Layer::Seams, "Seam"),
        ];
        choice(ui, "Paint", &mut self.layer, layers);
        if self.layer == Layer::Filaments {
            pick_filament(ui, &context.scene.filaments, &mut self.filament, "Erase");
        } else {
            let guides = [
                (Some(Force::Enforce), "Here"),
                (Some(Force::Block), "Not here"),
                (None, "Erase"),
            ];
            choice(ui, "Mark", &mut self.guide, guides);
        }
        let ways = [
            (Reach::Round, "Brush"),
            (Reach::Smooth, "Area"),
            (Reach::Piece, "Piece"),
            (Reach::One, "One"),
        ];
        choice(ui, "With", &mut self.reach, ways);
        match self.reach {
            Reach::Round => number(ui, "Brush size", " mm", 0.1..=200.0, 0.1, &mut self.size),
            Reach::Smooth => number(ui, "Turns up to", "°", 0.0..=90.0, 0.5, &mut self.angle),
            Reach::Piece => drop(ui.weak("Everything that's connected.")),
            Reach::One => drop(ui.weak("One triangle at a time.")),
        }
        if self.surface.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Getting the brush ready…");
            });
        }
        let back = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
        let pressed = !self.down && ui.input_mut(|input| input.consume_shortcut(&back));
        ui.horizontal(|ui| {
            let any = !self.strokes.is_empty();
            let button = eframe::egui::Button::new("Undo stroke");
            if ui.add_enabled(any, button).clicked() || pressed && any {
                self.take_back();
            }
            ui.weak(format!("{} triangles", count(self.painted.len())));
        });
        ui.small("Paint covers whole triangles, so large flat ones change all at once.");
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        let mut strokes: Vec<Stroke> = Vec::new();
        for ((_, triangle), paint) in &self.painted {
            match strokes.iter_mut().find(|stroke| stroke.paint == *paint) {
                Some(stroke) => stroke.triangles.push(*triangle),
                None => strokes.push(Stroke {
                    paint: *paint,
                    triangles: vec![*triangle],
                }),
            }
        }
        if strokes.is_empty() {
            return Err("Paint on the part to start.".to_owned());
        }
        Ok(Edit::Paint {
            object: self.object,
            strokes,
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        Some("Click or drag on the part to paint it. Drag beside it to turn.")
    }

    fn click(&mut self, hit: &Hit, context: &Context<'_>) {
        self.dab(hit.point, hit, context);
        self.down = false;
    }

    fn paints(&self) -> bool {
        true
    }

    fn brush(&mut self, dabs: &[Dab], context: &Context<'_>) {
        let from = |dab: &Dab| self.came_from(dab, context);
        let from: Vec<_> = dabs.iter().map(from).collect();
        let mut start = None;
        for (number, dab) in dabs.iter().enumerate() {
            let point = dab.hit.point;
            // A large brush doesn't have to stop at every pixel.
            let goes_on = from.get(number + 1).is_some_and(Option::is_some);
            let from = *start.get_or_insert(from[number].unwrap_or(point));
            let away = (0..3)
                .map(|axis| (point[axis] - from[axis]).powi(2))
                .sum::<f64>();
            if self.reach == Reach::Round && goes_on && away.sqrt() < self.size / 8.0 {
                continue;
            }
            self.dab(from, &dab.hit, context);
            start = None;
        }
        self.over = dabs.last().map(|dab| dab.hit);
    }

    fn lift(&mut self) {
        self.down = false;
    }

    fn hover(&mut self, hit: Option<Hit>) {
        self.over = hit.filter(|hit| hit.object == self.object);
    }

    fn layer(&self) -> Layer {
        self.layer
    }

    fn marks(&self, _: &Context<'_>) -> Vec<Mark> {
        let round = self.over.filter(|_| self.reach == Reach::Round);
        let mark = round.map(|hit| Mark::outline(hit.point, hit.facing, self.size));
        mark.into_iter().collect()
    }
}

/// The first filament that isn't what the part has already, to start painting with.
pub fn next_filament(object: &Object<i64>, filaments: &[studio_scene::Filament]) -> Option<u32> {
    let now = filaments
        .iter()
        .find(|filament| Some(filament.id) == object.filament);
    let other =
        |filament: &&studio_scene::Filament| now.is_none_or(|now| rgb(filament) != rgb(now));
    let picked = filaments.iter().find(other).or(filaments.first());
    picked.map(|filament| filament.id)
}
