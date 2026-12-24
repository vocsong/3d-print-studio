//! Measuring with two clicks: how far apart they are, and what's there.

use super::tool::Context;
use crate::{
    engine::Working,
    text::{length, place as point_text},
    theme,
    view::{Hit, Mark},
};
use eframe::egui::{Grid, RichText, Ui};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};
use studio_inspect::{Between, Exact, Form, MeshSide, Near, Side, compare, is_exact, side, snap};
use studio_mesh::{Bounds, Surface};

type Point = [f64; 3];

/// A click this many pixels from a corner or an edge was meant for that.
const REACH: f64 = 8.0;
/// Lines to draw around one side. More would only hide the part.
const DRAWN: usize = 3000;

/// Numbers from triangles are as good as the file, which is about this many decimals.
const ROUGH: usize = 2;
const FINE: usize = 3;

/// The places that are being measured, on one plate at one version.
pub struct Measure {
    pub plate: String,
    revision: i64,
    /// Two at most.
    places: Vec<Place>,
    /// Where a click would be now.
    over: Option<(Point, Near)>,
    /// Of each mesh that was pointed at. Working it out takes a moment for a large one.
    surfaces: HashMap<i64, Arc<OnceLock<Surface>>>,
    preparing: Option<Working<()>>,
}

/// A click.
struct Place {
    object: u32,
    part: String,
    at: Point,
    near: Near,
    /// What's there, until that's known.
    looking: Option<Working<Looked>>,
    side: Option<MeshSide>,
    /// The part's size.
    bounds: Bounds,
    /// The same from the exact shape, for parts that have one.
    asking: Option<Working<Exact>>,
    exact: Option<Result<Exact, String>>,
}

struct Looked {
    at: Point,
    near: Near,
    side: Option<MeshSide>,
}

impl Measure {
    pub fn new(plate: &str, revision: i64) -> Self {
        Self {
            plate: plate.to_owned(),
            revision,
            places: Vec::new(),
            over: None,
            surfaces: HashMap::new(),
            preparing: None,
        }
    }

    /// Starts over. Returns false if there was nothing yet.
    pub fn clear(&mut self) -> bool {
        let any = !self.places.is_empty();
        self.places.clear();
        any
    }

    fn surface(&mut self, mesh: i64) -> Arc<OnceLock<Surface>> {
        self.surfaces.entry(mesh).or_default().clone()
    }

    /// The pointer is above this, or nothing. `pixel` is how wide one is there. Returns true if
    /// something else has to be drawn now.
    pub fn hover(&mut self, hit: Option<Hit>, pixel: f64, context: &Context<'_>) -> bool {
        let found = hit.and_then(|hit| Some((hit, context.object(hit.object)?)));
        let over = found.map(|(hit, object)| {
            let known = self.surface(object.mesh);
            if let Some(surface) = known.get() {
                let reach = REACH * pixel;
                return snap(surface, hit.triangle, hit.point, reach, &object.transform);
            }
            if self.preparing.is_none()
                && let Some(mesh) = context.shapes.meshes.get(&object.mesh).cloned()
            {
                self.preparing = Some(context.engine.work(false, move |_, _| {
                    known.get_or_init(|| Surface::new(mesh));
                    Ok(())
                }));
            }
            (hit.point, Near::Nothing)
        });
        let moved = self.over != over;
        self.over = over;
        moved
    }

    pub fn click(&mut self, hit: Hit, pixel: f64, context: &Context<'_>) {
        let Some(object) = context.object(hit.object) else {
            return;
        };
        let Some(mesh) = context.shapes.meshes.get(&object.mesh).cloned() else {
            return;
        };
        if self.places.len() == 2 {
            self.places.clear();
        }
        let corners = mesh.triangles()[hit.triangle as usize];
        let corners = corners.map(|corner| {
            let corner = mesh.vertices()[corner as usize].map(f64::from);
            object.transform.apply(corner)
        });
        let asking = is_exact(object).then(|| context.engine.measure(object.clone(), corners));
        let (known, transform) = (self.surface(object.mesh), object.transform);
        // It's closed, but everything looks inwards. So what looks like a hole is a rod.
        let report = &object.report;
        let inside_out = report.watertight && report.winding_consistent && report.volume.is_none();
        let looking = context.engine.work(false, move |_, _| {
            let surface = known.get_or_init(|| Surface::new(mesh));
            let reach = REACH * pixel;
            let (at, near) = snap(surface, hit.triangle, hit.point, reach, &transform);
            let mut side = side(surface, hit.triangle, &transform);
            if let Some(side) = side.as_mut().filter(|_| inside_out) {
                side.side.form = side.side.form.turned_over();
            }
            Ok(Looked { at, near, side })
        });
        self.places.push(Place {
            object: object.id,
            part: object.name.clone(),
            at: hit.point,
            near: Near::Nothing,
            looking: Some(looking),
            side: None,
            bounds: object.bounds,
            asking,
            exact: None,
        });
    }

    /// Picks up what was worked out in the background.
    fn receive(&mut self) {
        if self
            .preparing
            .as_ref()
            .is_some_and(|work| work.answer().is_some())
        {
            self.preparing = None;
        }
        for place in &mut self.places {
            if let Some(looked) = place.looking.as_ref().and_then(Working::answer) {
                place.looking = None;
                if let Ok(looked) = looked {
                    (place.at, place.near, place.side) = (looked.at, looked.near, looked.side);
                }
            }
            if let Some(exact) = place.asking.as_ref().and_then(Working::answer) {
                (place.asking, place.exact) = (None, Some(exact));
            }
        }
    }

    pub fn marks(&self) -> Vec<Mark> {
        let mut marks = Vec::new();
        for place in &self.places {
            let outline = place.side.iter().flat_map(|side| &side.outline);
            marks.extend(outline.take(DRAWN).map(|[from, to]| Mark::line(*from, *to)));
        }
        if let [one, other] = &self.places[..] {
            let middle = std::array::from_fn(|axis| f64::midpoint(one.at[axis], other.at[axis]));
            marks.push(Mark::line(one.at, other.at));
            marks.push(Mark::words(middle, length(away(one.at, other.at), ROUGH)));
        }
        marks.extend(self.places.iter().map(|place| Mark::dot(place.at)));
        if let Some((at, near)) = self.over {
            marks.push(Mark::ring(at));
            match near {
                Near::Corner => marks.push(Mark::words(at, "Corner")),
                Near::Edge => marks.push(Mark::words(at, "Edge")),
                Near::Nothing => {}
            }
        }
        marks
    }

    /// Shows the card. Returns false once it should close.
    pub fn show(&mut self, ui: &mut Ui, revision: i64) -> bool {
        self.receive();
        if self.revision != revision {
            // The parts may be somewhere else now, or look different.
            self.revision = revision;
            self.clear();
        }
        let mut open = true;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Measure");
            match &self.places[..] {
                [] => {
                    ui.label(
                        "Click a place to see what's there. Click another one for the distance.",
                    );
                }
                [one] => {
                    one.show(ui, 1);
                    one.show_part(ui);
                }
                [one, other, ..] => {
                    show_distance(ui, one, other);
                    one.show(ui, 1);
                    if one.object != other.object {
                        one.show_part(ui);
                    }
                    other.show(ui, 2);
                    other.show_part(ui);
                }
            }
            ui.horizontal(|ui| {
                let any = !self.places.is_empty();
                if any && ui.button("Start again").clicked() {
                    self.clear();
                }
                open = !ui.button("Close").clicked();
            });
        });
        open
    }
}

fn away(from: Point, to: Point) -> f64 {
    let squares = (0..3).map(|axis| (to[axis] - from[axis]).powi(2));
    squares.sum::<f64>().sqrt()
}

fn show_distance(ui: &mut Ui, one: &Place, other: &Place) {
    let far = length(away(one.at, other.at), ROUGH);
    ui.label(RichText::new(far).heading());
    let [x, y, z] = [0, 1, 2].map(|axis| (other.at[axis] - one.at[axis]).abs());
    ui.label(format!(
        "{x:.ROUGH$} across, {y:.ROUGH$} deep, {z:.ROUGH$} up"
    ))
    .on_hover_text("Along the X, Y and Z axes of the bed, in millimetres");
    let sides = [one, other].map(Place::known);
    let [Some((one, fine)), Some((other, too))] = sides else {
        return;
    };
    let decimals = if fine && too { FINE } else { ROUGH };
    let far = |far: f64| length(far, decimals);
    let text = match compare(&one, &other) {
        None => return,
        Some(Between::Sides(apart)) if apart < 0.005 => "The sides are level.".to_owned(),
        Some(Between::Sides(apart)) => format!("The sides are {} apart.", far(apart)),
        Some(Between::Angle(degrees)) => format!("The sides are at {degrees:.1}°."),
        Some(Between::Middles(apart)) if apart < 0.005 => "They have the same middle.".to_owned(),
        Some(Between::Middles(apart)) => format!("Their middles are {} apart.", far(apart)),
        Some(Between::MiddleAndSide(apart)) => {
            format!("From its middle to the side it's {}.", far(apart))
        }
    };
    ui.label(text);
}

/// Which way a flat side faces, in words.
fn way([x, y, z]: Point) -> String {
    if z > 0.9999 {
        return "Flat, faces up".to_owned();
    }
    if z < -0.9999 {
        return "Flat, faces down".to_owned();
    }
    if z.abs() < 0.0017 {
        return "Flat, upright".to_owned();
    }
    let from_level = z.abs().atan2(x.hypot(y)).to_degrees();
    let degrees = 90.0 - from_level;
    let way = if z > 0.0 { "up" } else { "down" };
    format!("Flat, slopes {degrees:.1}° {way}")
}

impl Place {
    /// What's known about the side, and whether that's exact.
    fn known(&self) -> Option<(Side, bool)> {
        let rough = self.side.as_ref().map(|found| found.side);
        let exact = match &self.exact {
            Some(Ok(exact)) => exact.side,
            _ => None,
        };
        let exact = exact.map(|side| (side, true));
        exact.or(rough.map(|side| (side, false)))
    }

    fn show(&self, ui: &mut Ui, number: usize) {
        ui.separator();
        let what = match self.near {
            Near::Corner => "A corner of",
            Near::Edge => "An edge of",
            Near::Nothing => "On",
        };
        ui.label(
            RichText::new(format!("{number}. {what} {}", super::short(&self.part, 24))).strong(),
        );
        let facts = Grid::new(("place", number))
            .num_columns(2)
            .spacing([14.0, 2.0]);
        facts.min_row_height(18.0).show(ui, |ui| {
            let mut fact = |name: &str, value: String| {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            };
            fact("Place", point_text(self.at, ROUGH));
            if let Some((side, fine)) = self.known() {
                show_side(&side, if fine { FINE } else { ROUGH }, &mut fact);
            }
        });
    }

    /// The part as a whole, and how good the numbers are.
    fn show_part(&self, ui: &mut Ui) {
        let (bounds, decimals) = match &self.exact {
            Some(Ok(exact)) => (exact.bounds, FINE),
            _ => (self.bounds, ROUGH),
        };
        let [x, y, z] = bounds.size();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal_wrapped(|ui| {
                ui.weak("Whole part");
                ui.label(format!(
                    "{x:.decimals$} × {y:.decimals$} × {z:.decimals$} mm"
                ));
            });
        });
        match &self.exact {
            _ if self.looking.is_some() || self.asking.is_some() => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Working it out…");
                });
            }
            Some(Ok(exact)) if exact.side.is_some() => {
                ui.weak("Exact, from the CAD shape.");
            }
            Some(Ok(_)) if self.side.is_some() => {
                let text =
                    "Only the size of the part is exact. This side was measured on triangles.";
                ui.weak(text);
            }
            Some(Ok(_)) => drop(ui.weak("The size is exact, from the CAD shape.")),
            Some(Err(problem)) => drop(ui.weak(format!("Not exact. {problem}"))),
            None => {}
        }
    }
}

fn show_side(side: &Side, decimals: usize, fact: &mut dyn FnMut(&str, String)) {
    match side.form {
        Form::Flat {
            facing, openings, ..
        } => {
            fact("Side", way(facing));
            match openings {
                None | Some(0) => {}
                Some(holes) => fact("Holes in it", holes.to_string()),
            }
        }
        Form::Round {
            radius,
            length: long,
            whole,
            hollow,
            ..
        } => {
            // Only what goes all the way around is a hole or a rod. The rest is a groove, a rounded
            // edge, or one end of a slot.
            let what = match (whole, hollow) {
                (true, true) => "Round hole",
                (true, false) => "Round",
                (false, true) => "Rounded inwards",
                (false, false) => "Rounded",
            };
            fact("Side", what.to_owned());
            if whole {
                fact("Across", length(radius * 2.0, decimals));
            } else {
                fact("Radius", length(radius, decimals));
            }
            let name = if whole && hollow { "Depth" } else { "Length" };
            fact(name, length(long, decimals));
        }
        Form::Other => fact("Side", "Bent".to_owned()),
    }
    fact("Area", format!("{:.ROUGH$} mm²", side.area));
}
