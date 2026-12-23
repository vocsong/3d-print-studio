//! Looking a plate over for things that often go wrong when it's printed.

use super::{Shapes, facts::off_the_bed, find_plate, plate_name, short};
use crate::{
    engine::{Engine, Working},
    text::count,
    theme,
    view::Mark,
};
use eframe::egui::{RichText, ScrollArea, Ui};
use std::collections::BTreeSet;
use studio_inspect::{PairReport, PartReport, Report, Settings, Spot, Trouble, printing};
use studio_mesh::Bounds;
use studio_scene::{Object, Scene};

/// Triangles to draw for one find. More would only hide the part.
const DRAWN: usize = 300;

/// How tall the list can get before it scrolls. The rest of the page needs room too.
const LIST: f32 = 210.0;

/// The checks of one plate, as it was at one version.
pub struct Checks {
    pub plate: String,
    revision: i64,
    settings: Settings,
    looking: Option<Working<Report>>,
    found: Option<Result<Vec<Find>, String>>,
    /// The find that the view shows.
    shown: Option<usize>,
}

/// One thing that may go wrong.
struct Find {
    text: String,
    /// What helps.
    advice: &'static str,
    /// The parts it's about.
    parts: Vec<u32>,
    marks: Vec<Mark>,
    place: Bounds,
}

/// What the user picked from the list.
pub struct Look {
    pub parts: Vec<u32>,
    pub place: Bounds,
}

impl Checks {
    pub fn start(
        engine: &Engine,
        scene: &Scene<i64>,
        revision: i64,
        plate: &str,
        settings: Settings,
    ) -> Self {
        let found = find_plate(scene, plate).clone();
        Self {
            plate: plate.to_owned(),
            revision,
            settings,
            looking: Some(engine.inspect(scene.clone(), found, settings)),
            found: None,
            shown: None,
        }
    }

    pub fn marks(&self) -> &[Mark] {
        let found = self.found.as_ref().and_then(|found| found.as_ref().ok());
        let shown = found.zip(self.shown).and_then(|(found, n)| found.get(n));
        shown.map_or(&[], |find| &find.marks)
    }

    /// Shows the card. `None` in the answer closes it.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        scene: &Scene<i64>,
        revision: i64,
        shapes: &Shapes,
    ) -> Option<Option<Look>> {
        if let Some(answer) = self.looking.as_ref().and_then(Working::answer) {
            self.looking = None;
            let line = self.settings.line;
            self.found = Some(answer.map(|r| finds(&r, scene, &self.plate, shapes, line)));
        }
        let stale = self.revision != revision;
        if stale {
            // The numbers of triangles may mean something else now.
            self.shown = None;
        }
        let (mut look, mut close, mut again) = (None, false, false);
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let position = scene.plates.iter().position(|plate| plate.id == self.plate);
            let plate = position.map(|position| plate_name(&scene.plates[position], position));
            ui.strong(format!("Checks of {}", plate.unwrap_or_default()));
            match &self.found {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking it over…");
                    });
                }
                Some(Err(problem)) => {
                    ui.colored_label(theme::ERROR, problem);
                }
                Some(Ok(_)) if stale => {
                    ui.colored_label(theme::WARNING, "Something changed since.");
                }
                Some(Ok(found)) => {
                    ui.weak(match found.len() {
                        0 => "Nothing found. That's no promise that it prints well.".to_owned(),
                        1 => "1 thing to look at.".to_owned(),
                        many => format!("{many} things to look at."),
                    });
                    let list = ScrollArea::vertical().max_height(LIST);
                    list.show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for (number, find) in found.iter().enumerate() {
                            if find.show(ui, self.shown == Some(number)) {
                                self.shown = Some(number);
                                look = Some(Look {
                                    parts: find.parts.clone(),
                                    place: find.place,
                                });
                            }
                        }
                    });
                }
            }
            let Settings {
                first_layer, line, ..
            } = self.settings;
            let text = format!("For lines of {line} mm and a first layer of {first_layer} mm.");
            ui.small(RichText::new(text).weak());
            ui.horizontal(|ui| {
                again = self.found.is_some() && ui.button("Check again").clicked();
                close = ui.button("Close").clicked();
            });
        });
        if again {
            *self = Self::start(engine, scene, revision, &self.plate, self.settings);
        }
        if close { None } else { Some(look) }
    }
}

impl Find {
    /// Returns true if the user wants to see it.
    fn show(&self, ui: &mut Ui, shown: bool) -> bool {
        let row = ui.selectable_label(shown, RichText::new(&self.text));
        ui.weak(self.advice);
        ui.add_space(4.0);
        row.on_hover_text("Show where").clicked()
    }
}

/// A part with where its triangles are.
struct Part<'a> {
    object: &'a Object<i64>,
    name: String,
    corners: Vec<[[f64; 3]; 3]>,
}

fn around(points: impl Iterator<Item = [f64; 3]>) -> Option<Bounds> {
    let point = |place| Bounds {
        min: place,
        max: place,
    };
    points.map(point).reduce(|a, b| a.with(&b))
}

impl Part<'_> {
    /// Outlines of these triangles, and where they are.
    fn mark(&self, triangles: impl IntoIterator<Item = u32>) -> Vec<[[f64; 3]; 3]> {
        let triangles: BTreeSet<u32> = triangles.into_iter().collect();
        let corners = triangles.into_iter().take(DRAWN);
        corners
            .filter_map(|triangle| self.corners.get(triangle as usize).copied())
            .collect()
    }

    fn find(&self, text: String, advice: &'static str, corners: Vec<[[f64; 3]; 3]>) -> Find {
        find(
            text,
            advice,
            vec![self.object.id],
            corners,
            self.object.bounds,
        )
    }

    /// Something in level cuts.
    fn cuts(&self, text: String, advice: &'static str, spots: &[Spot]) -> Find {
        let mut marks = Vec::new();
        for spot in spots.iter().take(DRAWN) {
            let ([x, y], [right, back]) = (spot.low, spot.high);
            marks.push(Mark::rectangle([x, y, spot.height], [right - x, back - y]));
        }
        let place = around(
            spots
                .iter()
                .flat_map(|spot| [spot.low, spot.high].map(|[x, y]| [x, y, spot.height])),
        );
        Find {
            text,
            advice,
            parts: vec![self.object.id],
            marks,
            place: place.unwrap_or(self.object.bounds),
        }
    }
}

fn find(
    text: String,
    advice: &'static str,
    parts: Vec<u32>,
    corners: Vec<[[f64; 3]; 3]>,
    otherwise: Bounds,
) -> Find {
    Find {
        text,
        advice,
        parts,
        place: around(corners.iter().flatten().copied()).unwrap_or(otherwise),
        marks: corners.into_iter().map(Mark::triangle).collect(),
    }
}

/// Such as "in 3 places", or "in more than 1,000 places".
fn places(number: usize, trouble: &Trouble) -> String {
    match number {
        _ if trouble.more => format!("in more than {} places", count(number)),
        1 => "in one place".to_owned(),
        many => format!("in {} places", count(many)),
    }
}

/// The heights of cuts, such as "at 2 mm" or "from 2 to 14 mm".
fn heights(spots: &[Spot]) -> String {
    let height = |spot: Option<&Spot>| spot.map_or(0.0, |spot| spot.height);
    let (low, high) = (height(spots.first()), height(spots.last()));
    if high - low < 0.05 {
        format!("at a height of {low:.1} mm")
    } else {
        format!("between {low:.1} and {high:.1} mm up")
    }
}

/// Puts a report into words.
fn finds(
    report: &Report,
    scene: &Scene<i64>,
    plate: &str,
    shapes: &Shapes,
    line: f64,
) -> Vec<Find> {
    let objects = printing(scene, find_plate(scene, plate));
    let part = |object: &&'_ Object<i64>| {
        let mesh = shapes.meshes.get(&object.mesh);
        let place = &object.transform;
        let corners = mesh.into_iter().flat_map(|mesh| mesh.corners());
        let corners = corners.map(|corners| corners.map(|c| place.apply(c.map(f64::from))));
        (short(&object.name, 30), corners.collect::<Vec<_>>())
    };
    let parts: Vec<_> = objects
        .iter()
        .map(|object| {
            let (name, corners) = part(object);
            Part {
                object,
                name,
                corners,
            }
        })
        .collect();
    let mut found = Vec::new();
    for pair in &report.pairs {
        if let [Some(one), Some(other)] = pair.parts.map(|part| parts.get(part)) {
            found.extend(find_pair(pair, one, other));
        }
    }
    for (part, report) in parts.iter().zip(&report.parts) {
        find_part(part, report, line, &mut found);
    }
    found
}

fn find_pair(pair: &PairReport, one: &Part<'_>, other: &Part<'_>) -> Option<Find> {
    let Trouble {
        crossing,
        doubled,
        touching,
        ..
    } = &pair.trouble;
    let (text, advice, faces) = if crossing.is_empty() {
        // Parts of one thing are meant to touch.
        if one.object.group.is_some() && one.object.group == other.object.group {
            return None;
        }
        (
            format!("{} and {} touch.", one.name, other.name),
            "They'd be printed as one piece. Move them apart if they shouldn't be.",
            [&doubled[..], &touching[..]].concat(),
        )
    } else {
        (
            format!("{} and {} overlap.", one.name, other.name),
            "Move them apart, or join them.",
            crossing.clone(),
        )
    };
    let mut corners = one.mark(faces.iter().map(|[face, _]| *face));
    corners.extend(other.mark(faces.iter().map(|[_, face]| *face)));
    let (a, b) = (one.object, other.object);
    Some(find(
        text,
        advice,
        vec![a.id, b.id],
        corners,
        a.bounds.with(&b.bounds),
    ))
}

fn find_part(part: &Part<'_>, report: &PartReport, line: f64, found: &mut Vec<Find>) {
    let (name, trouble) = (&part.name, &report.trouble);
    for problem in off_the_bed(&part.object.bounds) {
        // Such as "It isn't completely over the bed."
        let text = format!("{name}: {}{}", problem[..1].to_lowercase(), &problem[1..]);
        let mut find = part.find(
            text,
            "Move it. Arrange puts everything on the bed.",
            Vec::new(),
        );
        find.marks = Mark::block(&part.object.bounds);
        found.push(find);
    }
    let faces = |pairs: &[[u32; 2]]| part.mark(pairs.iter().flatten().copied());
    if !trouble.crossing.is_empty() {
        let places = places(trouble.crossing.len(), trouble);
        let text = format!("The surface of {name} goes through itself {places}.");
        let advice = "A slicer may leave gaps there, or fill what should be hollow.";
        found.push(part.find(text, advice, faces(&trouble.crossing)));
    }
    if !trouble.doubled.is_empty() {
        let places = places(trouble.doubled.len(), trouble);
        let text = format!("Faces of {name} lie on each other {places}.");
        let advice = "Repair can remove triangles that are there twice.";
        found.push(part.find(text, advice, faces(&trouble.doubled)));
    }
    if !trouble.touching.is_empty() {
        let places = places(trouble.touching.len(), trouble);
        let text = format!("{name} touches itself {places} without being joined there.");
        let advice = "It may come out weak there, or as one piece where it shouldn't.";
        found.push(part.find(text, advice, faces(&trouble.touching)));
    }

    let raised: Vec<_> = report.pieces.iter().filter(|piece| piece.raised).collect();
    let lowest = raised
        .iter()
        .map(|piece| piece.bounds)
        .reduce(|a, b| a.with(&b));
    if let Some(place) = lowest {
        let (text, advice) = if raised.len() == report.pieces.len() {
            let height = place.min[2];
            (
                format!("{name} starts {height:.2} mm above the bed."),
                "Drop to bed puts it down.",
            )
        } else {
            let (some, all) = (count(raised.len()), count(report.pieces.len()));
            (
                format!("{some} of {all} pieces of {name} start above the bed."),
                "They need support, or something under them.",
            )
        };
        let mut find = part.find(text, advice, Vec::new());
        find.marks = Mark::block(&place);
        find.place = place;
        found.push(find);
    }

    // What's in one of those is explained by that already.
    let explained = |low: [f64; 2], high: [f64; 2], height: f64| {
        raised.iter().any(|piece| {
            let Bounds { min, max } = piece.bounds;
            let within =
                |place: f64, axis: usize| (min[axis] - 0.01..=max[axis] + 0.01).contains(&place);
            let inside = |[x, y]: [f64; 2]| within(x, 0) && within(y, 1);
            inside(low) && inside(high) && within(height, 2)
        })
    };
    match &report.sections {
        None => {
            let text = format!("{name} isn't closed, so its walls can't be checked.");
            found.push(part.find(text, "Repair can close small holes.", Vec::new()));
        }
        Some(sections) => {
            if !sections.narrow.is_empty() {
                let heights = heights(&sections.narrow);
                let text = format!("{name} is thinner than one line ({line} mm) {heights}.");
                let advice = "That may not be printed at all.";
                found.push(part.cuts(text, advice, &sections.narrow));
            }
            if !sections.thin.is_empty() {
                let heights = heights(&sections.thin);
                let text = format!("{name} has a wall or rib under {line} mm {heights}.");
                let advice = "That may be left out or come out weak.";
                found.push(part.cuts(text, advice, &sections.thin));
            }
            let floating = sections.floating.iter();
            let floating = floating.filter(|spot| !explained(spot.low, spot.high, spot.height));
            let floating: Vec<Spot> = floating.copied().collect();
            if !floating.is_empty() {
                let heights = heights(&floating);
                let text = format!("Something in {name} starts in the air {heights}.");
                let advice = "It needs support, unless it's joined on in between.";
                found.push(part.cuts(text, advice, &floating));
            }
        }
    }
    for overhang in &report.overhangs {
        let (height, area) = (overhang.height, overhang.area);
        let text = format!("A level face of {name}, {area:.1} mm², hangs {height:.1} mm up.");
        let advice = "Nothing is between it and the bed. It needs support, or to be turned.";
        let faces = part.mark(overhang.triangles.iter().copied());
        let place = around(faces.iter().flatten().copied());
        let flat = |[x, y, _]: [f64; 3]| [x, y];
        if place.is_some_and(|place| explained(flat(place.min), flat(place.max), height)) {
            continue;
        }
        found.push(part.find(text, advice, faces));
    }
}
