//! Everything about one plate, in one report.

use crate::{
    overhang::{self, Overhang, overhangs},
    relation::{Point, Relation, Triangle, relation},
    sections::{Body, CUTS, Sections, sections},
    surface::{NEAR, Placed, Trouble, between, numbered, within},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, ops::ControlFlow};
use studio_mesh::{Bounds, Mesh, Transform};

/// Room for rounding, for what's exactly as high as the first layer.
const SAME: f64 = 1e-6;
/// How many of a piece's lowest corners are looked at.
const LOWEST: usize = 8;

/// What it's going to be printed with, in millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// How thick the first layer is.
    pub first_layer: f64,
    /// How wide one line of an outer wall is.
    pub line: f64,
    /// Level cuts to look at.
    pub cuts: usize,
}

impl Default for Settings {
    /// For a 0.4 mm nozzle.
    fn default() -> Self {
        Self {
            first_layer: 0.2,
            line: 0.42,
            cuts: CUTS,
        }
    }
}

/// A separate piece of a part.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    pub triangles: usize,
    /// Where it is on the plate.
    pub bounds: Bounds,
    /// It starts above the first layer.
    pub raised: bool,
    /// It's raised, but stands on something that starts lower, or in it.
    pub rests: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartReport {
    pub pieces: Vec<Piece>,
    pub trouble: Trouble,
    /// `None` if it isn't closed, or some of its faces look the wrong way. Then there's no telling
    /// what's inside, so nothing is known about its walls or what hangs.
    pub sections: Option<Sections>,
    pub overhangs: Vec<Overhang>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairReport {
    /// Their positions.
    pub parts: [usize; 2],
    /// Where they go into each other. `None` if they only touch.
    pub overlap: Option<Bounds>,
    pub trouble: Trouble,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// One for each part, in the same order.
    pub parts: Vec<PartReport>,
    /// Parts that are in each other's way.
    pub pairs: Vec<PairReport>,
}

/// A part with everything that's worked out about it once.
struct Part<'a> {
    mesh: &'a Mesh,
    place: &'a Transform,
    placed: Placed,
    /// Which piece each triangle is in.
    pieces: Vec<u32>,
    body: Option<Body>,
}

/// Looks at everything on a plate. Calls `check` often, and stops as soon as it fails.
pub fn inspect<E>(
    parts: &[(&Mesh, Transform)],
    settings: &Settings,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Report, E> {
    let floor = settings.first_layer + SAME;
    let mut report = Report::default();
    let mut all = Vec::new();
    for (mesh, place) in parts {
        check()?;
        let groups = mesh.pieces();
        let pieces = groups.iter().map(|triangles| {
            let bounds = mesh.placed_bounds_of(triangles, place);
            Piece {
                triangles: triangles.len(),
                bounds,
                raised: bounds.min[2] > floor,
                rests: false,
            }
        });
        let part = Part {
            mesh,
            place,
            placed: Placed::new(mesh, place),
            pieces: numbered(&groups),
            body: Body::new(mesh, place),
        };
        // The search works on the shape as it's stored, before it's stretched.
        let near = NEAR / place.volume_factor().cbrt();
        let mut sections = match &part.body {
            Some(body) => sections(body, settings.line, settings.cuts, check)?,
            None => None,
        };
        if let Some(sections) = &mut sections {
            part.find_homes(sections);
        }
        report.parts.push(PartReport {
            pieces: pieces.collect(),
            trouble: within(mesh, &part.pieces, near, check)?,
            sections,
            overhangs: Vec::new(),
        });
        all.push(part);
    }

    let looked: Vec<_> = all.iter().map(Part::to_look_at).collect();
    let overhangs = overhangs(&looked, floor, settings.line.powi(2), check)?;
    for (part, overhangs) in report.parts.iter_mut().zip(overhangs) {
        part.overhangs = overhangs;
    }

    for second in 0..all.len() {
        for first in 0..second {
            let (one, other) = (&all[first], &all[second]);
            let trouble = between(&one.placed, &other.placed, check)?;
            let overlap = match (&one.body, &other.body) {
                (Some(one), Some(other)) => one.shared(other, check)?,
                // Without an inside, only what goes through counts.
                _ => one.crossing(other, &trouble),
            };
            if overlap.is_some() || !trouble.is_empty() {
                report.pairs.push(PairReport {
                    parts: [first, second],
                    overlap,
                    trouble,
                });
            }
        }
    }
    report.pairs.sort_by_key(|pair| pair.parts);
    find_rests(&all, &mut report, check)?;
    Ok(report)
}

impl Part<'_> {
    fn to_look_at(&self) -> overhang::Part<'_> {
        overhang::Part {
            mesh: self.mesh,
            place: self.place,
            placed: &self.placed,
            pieces: &self.pieces,
            solid: self.body.is_some(),
        }
    }

    /// Around the triangles that go through each other, as far as they can have that in common.
    fn crossing(&self, other: &Self, trouble: &Trouble) -> Option<Bounds> {
        let around = |triangle: &Triangle| {
            let point = |place| Bounds {
                min: place,
                max: place,
            };
            let [a, b, c] = triangle.map(point);
            a.with(&b).with(&c)
        };
        let places = trouble.crossing.iter().map(|[a, b]| {
            let one = around(&self.placed.triangles[*a as usize]);
            let other = around(&other.placed.triangles[*b as usize]);
            Bounds {
                min: std::array::from_fn(|axis| one.min[axis].max(other.min[axis])),
                max: std::array::from_fn(|axis| one.max[axis].min(other.max[axis])),
            }
        });
        places.reduce(|a, b| a.with(&b))
    }

    /// Finds which piece each start belongs to. A start is at one of the part's corners.
    fn find_homes(&self, sections: &mut Sections) {
        if sections.starts.is_empty() {
            return;
        }
        // Cuts are made with 32-bit numbers.
        let key = |place: &Point| place.map(|value| (value as f32 + 0.0).to_bits());
        let mut homes: HashMap<[u32; 3], Option<usize>> = HashMap::new();
        homes.extend(
            sections
                .starts
                .iter()
                .map(|start| (key(&start.lowest), None)),
        );
        for (corners, piece) in self.placed.triangles.iter().zip(&self.pieces) {
            for corner in corners {
                if let Some(home) = homes.get_mut(&key(corner)) {
                    *home = Some(*piece as usize);
                }
            }
        }
        for start in &mut sections.starts {
            start.piece = homes[&key(&start.lowest)];
        }
    }

    /// The pieces that a place is inside of.
    fn around(&self, [x, y, z]: Point) -> Vec<usize> {
        // A little aside, or the line down could follow a side of a triangle.
        let (x, y) = (x + 1.37e-6, y + 0.83e-6);
        let mut turns: HashMap<u32, i32> = HashMap::new();
        let low = [x, y, f64::NEG_INFINITY];
        let _ = self.placed.boxes.meeting(low, [x, y, z], &mut |number| {
            let triangle = &self.placed.triangles[number as usize];
            let [a, b, c] = triangle.map(|corner| [corner[0] - x, corner[1] - y]);
            let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
            let shares = [cross(b, c), cross(c, a), cross(a, b)];
            let whole: f64 = shares.iter().sum();
            if whole != 0.0 && shares.iter().all(|share| share * whole.signum() > 0.0) {
                let there = (0..3).map(|i| shares[i] / whole * triangle[i][2]);
                if there.sum::<f64>() < z {
                    let up = (whole > 0.0) != self.place.mirrors();
                    *turns.entry(self.pieces[number as usize]).or_default() +=
                        if up { -1 } else { 1 };
                }
            }
            ControlFlow::<()>::Continue(())
        });
        let inside = turns.into_iter().filter(|(_, turns)| *turns > 0);
        inside.map(|(piece, _)| piece as usize).collect()
    }
}

/// Finds the raised pieces that stand on something that starts lower, or in it.
fn find_rests<E>(
    parts: &[Part<'_>],
    report: &mut Report,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<(), E> {
    let bottom = |report: &Report, (part, piece): (usize, usize)| {
        report.parts[part].pieces[piece].bounds.min[2]
    };
    let mut resting: Vec<(usize, usize)> = Vec::new();
    let own = report.parts.iter().enumerate();
    let own = own.map(|(part, report)| ([part, part], &report.trouble));
    let pairs = report.pairs.iter().map(|pair| (pair.parts, &pair.trouble));
    for ([one, other], trouble) in own.chain(pairs) {
        check()?;
        for [a, b] in trouble.pairs() {
            for (upper, lower) in [((one, *a), (other, *b)), ((other, *b), (one, *a))] {
                let home = |(part, triangle): (usize, u32)| {
                    (part, parts[part].pieces[triangle as usize] as usize)
                };
                let corners = |(part, triangle): (usize, u32)| {
                    &parts[part].placed.triangles[triangle as usize]
                };
                let height = bottom(report, home(upper));
                if bottom(report, home(lower)) < height - NEAR
                    && stands(corners(upper), corners(lower), height)
                {
                    resting.push(home(upper));
                }
            }
        }
    }
    for (part, piece) in resting {
        let piece = &mut report.parts[part].pieces[piece];
        piece.rests = piece.raised;
    }

    for (part, own) in parts.iter().enumerate() {
        let mut lowest: HashMap<usize, Vec<Point>> = HashMap::new();
        for (triangle, piece) in own.placed.triangles.iter().zip(&own.pieces) {
            let known = &report.parts[part].pieces[*piece as usize];
            if !known.raised || known.rests {
                continue;
            }
            for corner in triangle {
                if corner[2] <= known.bounds.min[2] + NEAR {
                    let corners = lowest.entry(*piece as usize).or_default();
                    if corners.len() < LOWEST && !corners.contains(corner) {
                        corners.push(*corner);
                    }
                }
            }
        }
        for (piece, corners) in lowest {
            check()?;
            let height = bottom(report, (part, piece));
            let inside = corners.into_iter().any(|corner| {
                parts.iter().enumerate().any(|(other, around)| {
                    around.around(corner).into_iter().any(|home| {
                        (other, home) != (part, piece)
                            && bottom(report, (other, home)) < height - NEAR
                    })
                })
            });
            report.parts[part].pieces[piece].rests = inside;
        }
    }
    Ok(())
}

/// Whether one of two triangles that touch is at the bottom of its piece, which is this high, and
/// on the other one rather than beside it.
fn stands(upper: &Triangle, lower: &Triangle, height: f64) -> bool {
    let flat = |triangle: &Triangle| triangle.map(|[x, y, _]| [x, y, 0.0]);
    upper.iter().any(|corner| corner[2] <= height + NEAR)
        && relation(&flat(upper), &flat(lower)) == Relation::Overlap
}
