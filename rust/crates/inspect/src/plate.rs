//! Everything about one plate, in one report.

use crate::{
    distance::{depth, facing, from_triangle, gap, middle},
    inside::{next_below, turns},
    overhang::{self, Overhang, level, overhangs},
    relation::{Point, Relation, Triangle, relation},
    sections::{Body, CUTS, Sections, sections},
    surface::{NEAR, Placed, Trouble, between, numbered, within},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
    ops::ControlFlow,
};
use studio_mesh::{Bounds, Mesh, Transform};

/// Room for rounding, for what's exactly as high as the first layer.
const SAME: f64 = 1e-6;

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
    /// It's raised, but something that starts lower holds it up.
    pub held: bool,
    /// How high the next thing below it goes, if it's raised and nothing holds it up. `None` if
    /// there's only the bed.
    pub below: Option<f64>,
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
    /// Which pieces aren't closed, so there's no telling what's inside them.
    open: Vec<bool>,
    /// It has an outside.
    solid: bool,
    /// Kept only if another part is near.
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
    let mut groups = Vec::new();
    for (mesh, place) in parts {
        check()?;
        let own = mesh.pieces();
        let pieces = own.iter().map(|triangles| {
            let bounds = mesh.placed_bounds_of(triangles, place);
            Piece {
                triangles: triangles.len(),
                bounds,
                raised: bounds.min[2] > floor,
                held: false,
                below: None,
            }
        });
        report.parts.push(PartReport {
            pieces: pieces.collect(),
            trouble: Trouble::default(),
            sections: None,
            overhangs: Vec::new(),
        });
        groups.push(own);
    }
    let whole = |part: &PartReport| {
        let bounds = part.pieces.iter().map(|piece| piece.bounds);
        bounds.reduce(|a, b| a.with(&b))
    };
    let bounds: Vec<_> = report.parts.iter().map(whole).collect();
    let near = |one: usize, other: usize| match (&bounds[one], &bounds[other]) {
        (Some(one), Some(other)) => Body::is_near(one, other),
        _ => false,
    };

    for (number, ((mesh, place), groups)) in parts.iter().zip(groups).enumerate() {
        check()?;
        let mut part = Part {
            mesh,
            place,
            placed: Placed::new(mesh, place),
            pieces: numbered(&groups),
            open: vec![false; groups.len()],
            solid: false,
            body: None,
        };
        for triangle in mesh.unclosed() {
            part.open[part.pieces[triangle as usize] as usize] = true;
        }
        let known = &mut report.parts[number];
        if let Some(body) = Body::new(mesh, place) {
            known.sections = sections(&body, settings.line, settings.cuts, check)?;
            part.solid = true;
            // They take a lot of memory.
            let neighbours = (0..parts.len()).any(|other| other != number && near(number, other));
            part.body = neighbours.then_some(body);
        }
        if let Some(sections) = &mut known.sections {
            part.find_homes(sections);
        }
        // The search works on the shape as it's stored, before it's stretched.
        let near = NEAR / place.volume_factor().cbrt();
        known.trouble = within(mesh, &part.pieces, near, check)?;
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
                // They aren't near each other.
                _ if one.solid && other.solid => None,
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
    find_support(&all, &mut report, check)?;
    Ok(report)
}

impl Part<'_> {
    fn to_look_at(&self) -> overhang::Part<'_> {
        overhang::Part {
            mesh: self.mesh,
            place: self.place,
            placed: &self.placed,
            pieces: &self.pieces,
            solid: self.solid,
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
}

/// Finds out for each raised piece whether something lower holds it up, and if not, what's below it.
fn find_support<E>(
    parts: &[Part<'_>],
    report: &mut Report,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<(), E> {
    let bottoms = report.parts.iter().map(|part| {
        let bottoms = part.pieces.iter().map(|piece| piece.bounds.min[2]);
        bottoms.collect::<Vec<_>>()
    });
    let bottoms: Vec<_> = bottoms.collect();
    for (own, part) in parts.iter().enumerate() {
        // The triangles that go all the way down, for each raised piece.
        let mut lowest: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for ((number, triangle), piece) in (0..).zip(&part.placed.triangles).zip(&part.pieces) {
            let bottom = bottoms[own][*piece as usize];
            let raised = report.parts[own].pieces[*piece as usize].raised;
            if raised && triangle.iter().any(|corner| corner[2] <= bottom + NEAR) {
                lowest.entry(*piece).or_default().push(number);
            }
        }
        for (piece, triangles) in lowest {
            check()?;
            let support = Support {
                parts,
                bottoms: &bottoms,
                own,
                piece,
                triangles: triangles
                    .iter()
                    .map(|number| part.placed.triangles[*number as usize])
                    .collect(),
            };
            let held = support.is_held(check)?;
            let piece = &mut report.parts[own].pieces[piece as usize];
            (piece.held, piece.below) = (held, None);
            if !held {
                piece.below = support.next_below();
            }
        }
    }
    Ok(())
}

/// What may hold up a piece.
struct Support<'a> {
    parts: &'a [Part<'a>],
    /// How low each piece of each part goes.
    bottoms: &'a [Vec<f64>],
    /// The piece it's about, and the part that has it.
    own: usize,
    piece: u32,
    /// Its triangles that go all the way down.
    triangles: Vec<Triangle>,
}

impl Support<'_> {
    fn bottom(&self) -> f64 {
        self.bottoms[self.own][self.piece as usize]
    }

    /// Whether this piece is another one, and starts lower.
    fn is_lower(&self, part: usize, piece: u32) -> bool {
        let itself = (part, piece) == (self.own, self.piece);
        !itself && self.bottoms[part][piece as usize] < self.bottom() - NEAR
    }

    /// Whether anything does. A level face only has to rest on something somewhere: if the rest of
    /// it hangs, that's found as such. An edge or a point needs something everywhere, or a long arm
    /// would count as held by what it's stuck in.
    fn is_held<E>(&self, check: &dyn Fn() -> Result<(), E>) -> Result<bool, E> {
        let all = || self.triangles.iter();
        let flat: Vec<_> = all().filter(|triangle| level(triangle).is_some()).collect();
        if flat.is_empty() {
            for corner in self.corners() {
                check()?;
                if !self.holds(corner) {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        for (number, face) in flat.iter().enumerate() {
            if number.is_multiple_of(64) {
                check()?;
            }
            if self.rests(face) {
                return Ok(true);
            }
        }
        // If it's inside something altogether, no surface comes near.
        Ok(some(&flat).any(|face| self.is_inside(middle(face))))
    }

    /// Its lowest corners.
    fn corners(&self) -> Vec<Point> {
        let mut corners: Vec<Point> = self.triangles.iter().flatten().copied().collect();
        corners.retain(|corner| corner[2] <= self.bottom() + NEAR);
        corners.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        corners.dedup();
        some(&corners).copied().collect()
    }

    /// Calls `visit` with every triangle of lower pieces near this box.
    fn near(&self, low: Point, high: Point, mut visit: impl FnMut(&Part<'_>, u32) -> bool) -> bool {
        let (low, high) = (low.map(|v| v - NEAR), high.map(|v| v + NEAR));
        self.parts.iter().enumerate().any(|(number, part)| {
            let found = part.placed.boxes.meeting(low, high, &mut |triangle| {
                let lower = self.is_lower(number, part.pieces[triangle as usize]);
                if lower && visit(part, triangle) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
            found.is_break()
        })
    }

    /// Whether a level face at the bottom lies on something lower, or something comes up into it.
    fn rests(&self, face: &Triangle) -> bool {
        let bound = |pick: fn(f64, f64) -> f64| {
            [0, 1, 2].map(|axis| face.iter().map(|c| c[axis]).reduce(pick).unwrap_or(0.0))
        };
        let flat = |triangle: &Triangle| triangle.map(|[x, y, _]| [x, y, 0.0]);
        self.near(bound(f64::min), bound(f64::max), |part, number| {
            let other = &part.placed.triangles[number as usize];
            match relation(face, other) {
                Relation::Crossing if depth(face, other) > NEAR => true,
                Relation::Apart if gap(face, other) > NEAR => false,
                // Beside it isn't below it.
                _ => relation(&flat(face), &flat(other)) == Relation::Overlap,
            }
        })
    }

    /// Whether a corner at the bottom stands on something lower, or is in it.
    fn holds(&self, corner: Point) -> bool {
        const UPRIGHT: f64 = 0.02;
        let on = self.near(corner, corner, |part, number| {
            let other = &part.placed.triangles[number as usize];
            let lies = facing(other).is_some_and(|facing| facing[2].abs() > UPRIGHT);
            lies && from_triangle(corner, other) <= NEAR
        });
        on || self.is_inside(corner)
    }

    fn is_inside(&self, place: Point) -> bool {
        self.parts.iter().enumerate().any(|(number, part)| {
            let counts = |triangle: u32| {
                let piece = part.pieces[triangle as usize];
                self.is_lower(number, piece) && !part.open[piece as usize]
            };
            turns(&part.placed, part.place.mirrors(), place, counts) > 0
        })
    }

    /// How high the next thing below goes.
    fn next_below(&self) -> Option<f64> {
        let flat = self.triangles.iter().filter(|face| level(face).is_some());
        let flat: Vec<Point> = flat.map(middle).collect();
        let corners = self.corners();
        let places = some(&flat).chain(&corners);
        let found = places.flat_map(|place| {
            self.parts.iter().enumerate().filter_map(|(number, part)| {
                next_below(&part.placed, *place, |triangle| {
                    (number, part.pieces[triangle as usize]) != (self.own, self.piece)
                })
            })
        });
        found.reduce(f64::max)
    }
}

/// Not more than are needed to get an idea, spread over all of them.
fn some<T>(all: &[T]) -> impl Iterator<Item = &T> {
    const LOOKS: usize = 64;
    all.iter().step_by(all.len().div_ceil(LOOKS).max(1))
}
