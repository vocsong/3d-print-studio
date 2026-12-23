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
use eframe::egui::{Button, Key, KeyboardShortcut, Modifiers, Ui};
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

/// A stroke that's done, so it can be taken back and done again.
struct Done {
    paint: Paint,
    /// What it covered, and the paint that was there before.
    spots: Vec<(Spot, Option<Paint>)>,
}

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
    strokes: Vec<Done>,
    /// Strokes that were taken back, the last one first.
    undone: Vec<Done>,
    /// The last stroke isn't finished yet.
    down: bool,
    /// The user gave up on this stroke, but still holds the button.
    dropped: bool,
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
            undone: Vec::new(),
            down: false,
            dropped: false,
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
        let known = self.down && self.filled.contains(&hit.triangle);
        if hit.object != self.object || known {
            return;
        }
        let place = &object.transform;
        let covered = match self.reach {
            Reach::One => vec![hit.triangle],
            Reach::Piece => surface.piece(hit.triangle),
            Reach::Smooth => surface.smooth(hit.triangle, self.angle, place),
            Reach::Round => surface.swept(hit.triangle, [from, hit.point], self.size / 2.0, place),
        };
        self.cover(&covered);
        if matches!(self.reach, Reach::Piece | Reach::Smooth) {
            self.filled.extend(covered);
        }
    }

    /// Puts paint on these triangles, as part of the stroke that's going on.
    fn cover(&mut self, triangles: &[u32]) {
        let paint = self.paint();
        if !self.down {
            self.strokes.push(Done {
                paint,
                spots: Vec::new(),
            });
            self.undone.clear();
            self.filled.clear();
            self.down = true;
        }
        let Some(stroke) = self.strokes.last_mut() else {
            return;
        };
        for triangle in triangles {
            let spot = (self.layer, *triangle);
            let before = self.painted.insert(spot, paint);
            if before != Some(paint) {
                stroke.spots.push((spot, before));
            }
        }
    }

    /// The triangles between where the brush was a pixel earlier and where it is now, if the
    /// surface goes on. It doesn't if that was the edge of something in front.
    fn way(&self, dab: &Dab, context: &Context<'_>) -> Option<Vec<u32>> {
        // The surface is only about the part that's being painted.
        let (before, wide) = dab.before.filter(|_| dab.hit.object == self.object)?;
        let ends = [before, dab.hit].map(|hit| (hit.triangle, hit.point));
        let place = context.object(self.object)?.transform;
        let surface = self.surface.as_ref()?;
        surface.way(ends, wide, dab.looking, &place)
    }

    fn take_back(&mut self) {
        self.down = false;
        let Some(stroke) = self.strokes.pop() else {
            return;
        };
        for (spot, before) in stroke.spots.iter().rev() {
            match before {
                Some(paint) => self.painted.insert(*spot, *paint),
                None => self.painted.remove(spot),
            };
        }
        self.undone.push(stroke);
    }

    fn do_again(&mut self) {
        let Some(stroke) = self.undone.pop() else {
            return;
        };
        let spots = stroke.spots.iter().map(|(spot, _)| (*spot, stroke.paint));
        self.painted.extend(spots);
        self.strokes.push(stroke);
    }

    /// The buttons and keys for going back and forth between strokes.
    fn show_steps(&mut self, ui: &mut Ui) {
        // In a box that's being typed in, these keys are about the text.
        let free = !self.down && !ui.ctx().egui_wants_keyboard_input();
        let pressed = |modifiers, key| {
            let shortcut = KeyboardShortcut::new(modifiers, key);
            free && ui.input_mut(|input| input.consume_shortcut(&shortcut))
        };
        // The longer one first, or the shorter one would use it up.
        let again = pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || pressed(Modifiers::COMMAND, Key::Y);
        let back = pressed(Modifiers::COMMAND, Key::Z);
        ui.horizontal(|ui| {
            let button = |ui: &mut Ui, name: &str, any: bool| {
                ui.add_enabled(any, Button::new(name)).clicked()
            };
            if button(ui, "Undo stroke", !self.strokes.is_empty()) || back {
                self.take_back();
            }
            if button(ui, "Redo stroke", !self.undone.is_empty()) || again {
                self.do_again();
            }
        });
        ui.weak(format!("{} triangles", count(self.painted.len())));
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
        self.show_steps(ui);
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
        self.over = dabs.last().map(|dab| dab.hit);
        if self.dropped {
            return;
        }
        let ways: Vec<_> = dabs.iter().map(|dab| self.way(dab, context)).collect();
        let mut start = None;
        for (number, dab) in dabs.iter().enumerate() {
            let (point, way) = (dab.hit.point, &ways[number]);
            let came_from = dab.before.filter(|_| way.is_some());
            let from = *start.get_or_insert(came_from.map_or(point, |(before, _)| before.point));
            // However small the brush is, the line it draws has no gaps.
            if let Some(way) = way
                && matches!(self.reach, Reach::Round | Reach::One)
            {
                self.cover(way);
            }
            // A large brush doesn't have to stop at every pixel.
            let goes_on = ways.get(number + 1).is_some_and(Option::is_some);
            let away = (0..3)
                .map(|axis| (point[axis] - from[axis]).powi(2))
                .sum::<f64>();
            if self.reach == Reach::Round && goes_on && away.sqrt() < self.size / 8.0 {
                continue;
            }
            self.dab(from, &dab.hit, context);
            start = None;
        }
    }

    fn lift(&mut self) {
        (self.down, self.dropped) = (false, false);
    }

    fn escape(&mut self) -> bool {
        if !self.down {
            return self.dropped;
        }
        self.take_back();
        // It was never finished, so there's nothing to do again.
        self.undone.pop();
        self.dropped = true;
        true
    }

    fn losing(&self) -> Option<String> {
        let triangles = match self.painted.len() {
            0 => return None,
            1 => "one triangle".to_owned(),
            many => format!("{} triangles", count(many)),
        };
        Some(format!("The paint on {triangles} isn't saved yet."))
    }

    fn hover(&mut self, hit: Option<Hit>) -> bool {
        let over = hit.filter(|hit| hit.object == self.object);
        let moved = self.over != over;
        self.over = over;
        moved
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
