//! Everything about one plate, in one report.

use crate::{
    overhang::{Overhang, overhangs},
    sections::{CUTS, Sections, sections},
    surface::{Placed, Trouble, between, within},
};
use serde::{Deserialize, Serialize};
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartReport {
    pub pieces: Vec<Piece>,
    pub trouble: Trouble,
    /// `None` if it isn't closed, so there's no telling what's inside.
    pub sections: Option<Sections>,
    pub overhangs: Vec<Overhang>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairReport {
    /// Their positions.
    pub parts: [usize; 2],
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

/// Looks at everything on a plate. Calls `check` often, and stops as soon as it fails.
pub fn inspect<E>(
    parts: &[(&Mesh, Transform)],
    settings: &Settings,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Report, E> {
    let mut placed = Vec::new();
    for (mesh, place) in parts {
        check()?;
        placed.push(Placed::new(mesh, place));
    }
    let mut report = Report::default();
    for (mesh, place) in parts {
        let pieces = mesh.pieces().into_iter().map(|triangles| {
            let bounds = mesh.placed_bounds_of(&triangles, place);
            Piece {
                triangles: triangles.len(),
                bounds,
                raised: bounds.min[2] > settings.first_layer + SAME,
            }
        });
        report.parts.push(PartReport {
            pieces: pieces.collect(),
            trouble: within(mesh, check)?,
            sections: sections(mesh, place, settings.line, settings.cuts, check)?,
            overhangs: Vec::new(),
        });
    }

    let closed = parts.iter().map(|(mesh, _)| mesh.report().volume.is_some());
    let together = parts.iter().zip(&placed).zip(closed);
    let together: Vec<_> = together
        .map(|(((mesh, place), placed), closed)| (*mesh, place, placed, closed))
        .collect();
    let overhangs = overhangs(&together, settings.first_layer + SAME, check)?;
    for (part, overhangs) in report.parts.iter_mut().zip(overhangs) {
        part.overhangs = overhangs;
    }

    for second in 0..placed.len() {
        for first in 0..second {
            let trouble = between(&placed[first], &placed[second], check)?;
            if !trouble.is_empty() {
                report.pairs.push(PairReport {
                    parts: [first, second],
                    trouble,
                });
            }
        }
    }
    report.pairs.sort_by_key(|pair| pair.parts);
    Ok(report)
}
