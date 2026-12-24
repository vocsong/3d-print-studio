//! Looking a plate over for things that often go wrong when it's printed.

use super::{Shapes, facts::off_the_bed, find_plate, plate_name, short};
use crate::{
    engine::{Engine, Working},
    text::count,
    theme,
    view::Mark,
};
use eframe::egui::{RichText, ScrollArea, Ui};
use std::{collections::BTreeSet, sync::Arc};
use studio_inspect::{
    Kind, Overhang, PairReport, PartReport, Piece, Report, Settings, Spot, printing,
};
use studio_mesh::{Bounds, Mesh};
use studio_scene::{Object, Scene};

/// Triangles to draw for one find. More would only hide the part.
const DRAWN: usize = 300;

/// How tall the list can get before it scrolls. The rest of the page needs room too.
const LIST: f32 = 210.0;

/// At how many heights walls are measured. What's lower than the space between two of them can be
/// missed.
const CUTS: usize = 24;

/// What's this close in height, in millimetres, is the same place.
const SAME: f64 = 0.01;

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
    advice: String,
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
        let settings = Settings {
            cuts: CUTS,
            ..settings
        };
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
                first_layer,
                line,
                cuts,
            } = self.settings;
            let text = format!(
                "For lines of {line} mm and a first layer of {first_layer} mm. Walls are measured \
                 at {cuts} heights, so something small in between can be missed."
            );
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
        ui.weak(&self.advice);
        ui.add_space(4.0);
        row.on_hover_text("Show where").clicked()
    }
}

/// A part with where its triangles are.
struct Part<'a> {
    object: &'a Object<i64>,
    name: String,
    mesh: Option<&'a Arc<Mesh>>,
    corners: Vec<[[f64; 3]; 3]>,
}

fn around(points: impl Iterator<Item = [f64; 3]>) -> Option<Bounds> {
    let point = |place| Bounds {
        min: place,
        max: place,
    };
    points.map(point).reduce(|a, b| a.with(&b))
}

impl<'a> Part<'a> {
    fn new(object: &'a Object<i64>, shapes: &'a Shapes) -> Self {
        let (mesh, place) = (shapes.meshes.get(&object.mesh), &object.transform);
        let corners = mesh.into_iter().flat_map(|mesh| mesh.corners());
        let corners = corners.map(|corners| corners.map(|c| place.apply(c.map(f64::from))));
        Self {
            object,
            name: short(&object.name, 30),
            mesh,
            corners: corners.collect(),
        }
    }

    /// Outlines of these triangles, and where they are.
    fn mark(&self, triangles: impl IntoIterator<Item = u32>) -> Vec<[[f64; 3]; 3]> {
        let triangles: BTreeSet<u32> = triangles.into_iter().collect();
        let corners = triangles.into_iter().take(DRAWN);
        corners
            .filter_map(|triangle| self.corners.get(triangle as usize).copied())
            .collect()
    }

    fn find(&self, text: String, advice: impl Into<String>, corners: Vec<[[f64; 3]; 3]>) -> Find {
        find(
            text,
            advice,
            vec![self.object.id],
            corners,
            self.object.bounds,
        )
    }

    /// Something in level cuts.
    fn cuts(&self, text: String, advice: impl Into<String>, spots: &[Spot]) -> Find {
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
            advice: advice.into(),
            parts: vec![self.object.id],
            marks,
            place: place.unwrap_or(self.object.bounds),
        }
    }
}

fn find(
    text: String,
    advice: impl Into<String>,
    parts: Vec<u32>,
    corners: Vec<[[f64; 3]; 3]>,
    otherwise: Bounds,
) -> Find {
    Find {
        text,
        advice: advice.into(),
        parts,
        place: around(corners.iter().flatten().copied()).unwrap_or(otherwise),
        marks: corners.into_iter().map(Mark::triangle).collect(),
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
    let parts = objects.into_iter().map(|object| Part::new(object, shapes));
    let parts: Vec<_> = parts.collect();
    let mut found = Vec::new();
    for pair in &report.pairs {
        if let [Some(one), Some(other)] = pair.parts.map(|part| parts.get(part)) {
            let known = |part: &usize| report.parts[*part].sections.is_some();
            let sure = pair.parts.iter().all(known);
            found.extend(find_pair(pair, one, other, sure));
        }
    }
    for (part, report) in parts.iter().zip(&report.parts) {
        find_part(part, &parts, report, line, &mut found);
    }
    found
}

/// `sure` if both of them have an inside. Otherwise only surfaces can be compared.
fn find_pair(pair: &PairReport, one: &Part<'_>, other: &Part<'_>, sure: bool) -> Option<Find> {
    let (a, b) = (one.object, other.object);
    let trouble = &pair.trouble;
    let (text, advice, faces) = if pair.overlap.is_some() {
        let faces = [&trouble.crossing, &trouble.doubled];
        (
            format!("{} and {} overlap.", one.name, other.name),
            "Move them apart, or join them.",
            faces.into_iter().find(|faces| !faces.is_empty()),
        )
    } else {
        // Parts of one thing are meant to touch.
        if a.group.is_some() && a.group == b.group {
            return None;
        }
        let (touch, advice) = if sure {
            (
                "touch",
                "They'd be printed as one piece. Move them apart if they shouldn't be.",
            )
        } else {
            (
                "touch or overlap",
                "One of them isn't closed, so Studio can't tell which.",
            )
        };
        let text = format!("{} and {} {touch}.", one.name, other.name);
        (text, advice, None)
    };
    let faces: Vec<_> = match faces {
        Some(faces) => faces.iter().collect(),
        None if pair.overlap.is_none() => trouble.pairs().collect(),
        None => Vec::new(),
    };
    let mut corners = one.mark(faces.iter().map(|[face, _]| *face));
    corners.extend(other.mark(faces.iter().map(|[_, face]| *face)));
    let around = a.bounds.with(&b.bounds);
    let mut find = find(text, advice, vec![a.id, b.id], corners, around);
    if let Some(overlap) = pair.overlap {
        find.marks.extend(Mark::block(&overlap));
        find.place = overlap;
    }
    Some(find)
}

fn find_part(
    part: &Part<'_>,
    all: &[Part<'_>],
    report: &PartReport,
    line: f64,
    found: &mut Vec<Find>,
) {
    find_off_the_bed(part, found);
    find_trouble(part, report, found);
    find_raised(part, all, &report.pieces, found);
    match &report.sections {
        None => found.push(find_unknown(part)),
        Some(sections) => {
            let name = &part.name;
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
        }
    }
    find_hanging(part, report, found);
}

fn find_off_the_bed(part: &Part<'_>, found: &mut Vec<Find>) {
    for (problem, advice) in off_the_bed(&part.object.bounds) {
        // Such as "It isn't completely over the bed."
        let (first, rest) = problem.split_at(1);
        let text = format!("{}: {}{rest}", part.name, first.to_lowercase());
        let mut find = part.find(text, advice, Vec::new());
        find.marks = Mark::block(&part.object.bounds);
        found.push(find);
    }
}

/// Where the surface is in its own way.
fn find_trouble(part: &Part<'_>, report: &PartReport, found: &mut Vec<Find>) {
    let (Some(mesh), name) = (part.mesh, &part.name) else {
        return;
    };
    let places = report.trouble.places(mesh);
    for (kind, start, end, advice) in [
        (
            Kind::Crossing,
            format!("The surface of {name} goes through itself"),
            "",
            "A slicer may leave gaps there, or fill what should be hollow.",
        ),
        (
            Kind::Doubled,
            format!("Faces of {name} lie on each other"),
            "",
            "Repair can remove triangles that are there twice.",
        ),
        (
            Kind::Touching,
            format!("{name} touches itself"),
            " without being joined there",
            "It may come out weak there, or as one piece where it shouldn't.",
        ),
    ] {
        let these: Vec<_> = places.iter().filter(|place| place.kind == kind).collect();
        let many = match these.len() {
            0 => continue,
            1 => "in one place".to_owned(),
            many => format!("in {} places", count(many)),
        };
        // It stopped counting at some point.
        let more = if report.trouble.more { " or more" } else { "" };
        let faces = these.iter().flat_map(|place| &place.pairs).flatten();
        let faces = part.mark(faces.copied());
        found.push(part.find(format!("{start} {many}{more}{end}."), advice, faces));
    }
}

/// Whether nothing holds this piece up.
fn is_loose(piece: &Piece) -> bool {
    piece.raised && !piece.held
}

fn find_raised(part: &Part<'_>, all: &[Part<'_>], pieces: &[Piece], found: &mut Vec<Find>) {
    let loose: Vec<_> = pieces.iter().filter(|piece| is_loose(piece)).collect();
    let places = loose.iter().map(|piece| piece.bounds);
    let Some(place) = places.reduce(|a, b| a.with(&b)) else {
        return;
    };
    let name = &part.name;
    let gap = loose.iter().filter_map(|piece| {
        let below = piece.below?;
        Some(piece.bounds.min[2] - below)
    });
    let gap = gap.reduce(f64::min);
    let (text, advice) = if loose.len() == pieces.len() {
        // The button moves a whole group, until one of it is on the bed.
        let group = part.object.group.filter(|_| {
            let mut others = all.iter().map(|other| other.object);
            others.any(|other| other.group == part.object.group && other.bounds.min[2] < SAME)
        });
        let advice = match (gap, group) {
            (Some(gap), _) => {
                format!("There's a gap of {gap:.2} mm under it. Move it down onto what's there.")
            }
            (None, None) => "Nothing is under it. Drop to bed puts it down.".to_owned(),
            (None, Some(_)) => {
                "Nothing is under it. Ungroup it to put it down by itself.".to_owned()
            }
        };
        let height = place.min[2];
        (
            format!("{name} starts {height:.2} mm above the bed."),
            advice,
        )
    } else {
        let (some, all) = (count(loose.len()), count(pieces.len()));
        (
            format!("{some} of {all} pieces of {name} start above the bed."),
            "Nothing holds them up.".to_owned(),
        )
    };
    let mut find = part.find(text, advice, Vec::new());
    find.marks = loose
        .iter()
        .take(DRAWN / 6)
        .flat_map(|piece| Mark::block(&piece.bounds))
        .collect();
    find.place = place;
    found.push(find);
}

/// For a part without an inside to look at.
fn find_unknown(part: &Part<'_>) -> Find {
    let (name, report) = (&part.name, &part.object.report);
    let (why, advice) = if report.boundary_edges > 0 {
        ("isn't closed", "Repair can close small holes.")
    } else if report.non_manifold_edges > 0 {
        (
            "has edges where more than two faces meet",
            "Repair can remove triangles that are there twice.",
        )
    } else {
        (
            "has faces that look the wrong way",
            "Repair can turn them around.",
        )
    };
    let text = format!("{name} {why}, so its walls, overlaps and what hangs can't be checked.");
    part.find(text, advice, Vec::new())
}

/// What has nothing under it, apart from whole pieces. Those are listed already.
fn find_hanging(part: &Part<'_>, report: &PartReport, found: &mut Vec<Find>) {
    let name = &part.name;
    let at_the_bottom = |piece: usize, height: f64| {
        let piece = &report.pieces[piece];
        is_loose(piece) && height <= piece.bounds.min[2] + SAME
    };
    let hanging = report.overhangs.iter();
    let hanging = hanging.filter(|face| !at_the_bottom(face.piece, face.height));
    let hanging: Vec<&Overhang> = hanging.collect();
    for face in &hanging {
        let (height, area) = (face.height, face.area);
        let text = if face.whole {
            format!("A level face of {name}, {area:.1} mm², hangs {height:.1} mm up.")
        } else {
            format!("About {area:.0} mm² of a level face of {name} hangs {height:.1} mm up.")
        };
        let advice = "Nothing is between it and the bed. A short bridge may still print well.";
        let faces = part.mark(face.triangles.iter().copied());
        found.push(part.find(text, advice, faces));
    }

    let starts = report.sections.iter().flat_map(|sections| &sections.starts);
    for start in starts {
        let height = start.lowest[2];
        // A level face down there has been listed.
        let flat = hanging.iter().any(|face| {
            Some(face.piece) == start.piece
                && (face.height - height).abs() <= SAME
                && face.triangles.iter().any(|triangle| {
                    let corners = part.corners.get(*triangle as usize);
                    corners.is_some_and(|corners| corners.iter().any(|c| near(c, &start.lowest)))
                })
        });
        let known = start
            .piece
            .is_some_and(|piece| at_the_bottom(piece, height));
        if flat || known {
            continue;
        }
        let text = format!("Part of {name} starts {height:.1} mm up, joined to nothing below it.");
        let advice = "It may need support there.";
        let mut find = part.find(text, advice, Vec::new());
        find.marks = Mark::block(&start.bounds);
        find.place = start.bounds;
        found.push(find);
    }
}

fn near(a: &[f64; 3], b: &[f64; 3]) -> bool {
    (0..3).all(|axis| (a[axis] - b[axis]).abs() <= SAME)
}
