//! Level cuts through a part, to find what's thinner than a printed line, and what has nothing
//! under it.

use clipper2_rust::{
    ClipType, EndType, FillRule, JoinType, PathD, PathsD, Point as FlatPoint, PolyTreeD,
    area_paths, boolean_op_tree_d, difference_d, get_bounds_paths, inflate_paths_d,
    union_subjects_d,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use studio_mesh::{Mesh, Transform};

/// Cuts that are evenly spread over the height.
pub const CUTS: usize = 7;
/// Outlines are rounded to this many decimals, in millimetres.
const DECIMALS: i32 = 8;
/// Sides of a circle around a corner, when an outline grows or shrinks.
const ROUND: f64 = 16.0;
/// Something exactly as wide as a line isn't pointed out.
const SPARE: f64 = 0.002;
/// Around areas in different cuts, so that ones that just touch don't count as apart.
const PAD: f64 = 0.001;

/// Where something is in a cut.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spot {
    /// How far above the bed the cut is.
    pub height: f64,
    /// In square millimetres.
    pub area: f64,
    pub low: [f64; 2],
    pub high: [f64; 2],
}

/// What the cuts show, from the bottom up.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sections {
    /// How many separate areas there are in all cuts together.
    pub areas: usize,
    /// Areas that are thinner than a line everywhere.
    pub narrow: Vec<Spot>,
    /// Places in other areas that are thinner than a line, such as a rib.
    pub thin: Vec<Spot>,
    /// Areas with nothing below them in the cut before, and nothing beside them.
    pub floating: Vec<Spot>,
}

/// One area with its holes.
struct Area {
    outlines: PathsD,
    spot: Spot,
}

impl Area {
    fn new(outlines: PathsD, height: f64) -> Self {
        let bounds = get_bounds_paths(&outlines);
        Self {
            spot: Spot {
                height,
                area: area_paths(&outlines),
                low: [bounds.left, bounds.top],
                high: [bounds.right, bounds.bottom],
            },
            outlines,
        }
    }

    fn grown(&self, by: f64) -> PathsD {
        grown(&self.outlines, by)
    }
}

/// Moves the rims outwards, or inwards if `by` is negative.
fn grown(outlines: &PathsD, by: f64) -> PathsD {
    let flatness = (1.0 - (PI / ROUND).cos()) * by.abs();
    let (round, closed) = (JoinType::Round, EndType::Polygon);
    inflate_paths_d(outlines, by, round, closed, 2.0, DECIMALS, flatness)
}

/// Separates areas that don't touch.
fn areas(outlines: &PathsD, height: f64) -> Vec<Area> {
    let mut tree = PolyTreeD::new();
    let (join, rule) = (ClipType::Union, FillRule::Positive);
    boolean_op_tree_d(join, rule, outlines, &PathsD::new(), &mut tree, DECIMALS);
    let mut found = Vec::new();
    // The outlines are the first level, their holes the second, and what's inside a hole starts over.
    let mut waiting: Vec<usize> = tree.root().children().to_vec();
    while let Some(outline) = waiting.pop() {
        let outline = &tree.nodes[outline];
        let holes = outline.children().iter().map(|hole| &tree.nodes[*hole]);
        waiting.extend(holes.clone().flat_map(|hole| hole.children()));
        let rims = std::iter::once(outline).chain(holes);
        let rims = rims.map(|node| node.polygon().clone()).collect();
        found.push(Area::new(rims, height));
    }
    found.sort_by(|a, b| {
        a.spot.low[0]
            .total_cmp(&b.spot.low[0])
            .then(a.spot.low[1].total_cmp(&b.spot.low[1]))
    });
    found
}

fn apart(one: &Spot, other: &Spot) -> bool {
    (0..2).any(|axis| {
        one.high[axis] + PAD < other.low[axis] - PAD || other.high[axis] + PAD < one.low[axis] - PAD
    })
}

/// Cuts a part where it stands. `line` is how wide a printed line is. `None` if the part isn't
/// closed, so there's no telling what's inside.
pub fn sections<E>(
    mesh: &Mesh,
    place: &Transform,
    line: f64,
    cuts: usize,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Option<Sections>, E> {
    check()?;
    let solid = mesh.placed(place).and_then(|mesh| {
        let (bounds, solid) = (mesh.bounds(), mesh.to_solid()?);
        Ok((bounds, solid))
    });
    let Ok((bounds, solid)) = solid else {
        return Ok(None);
    };
    let (bottom, tall) = (bounds.min[2], bounds.size()[2]);
    let mut found = Sections::default();
    let mut below: Vec<Area> = Vec::new();
    for cut in 1..=cuts {
        check()?;
        let height = bottom + tall * cut as f64 / (cuts + 1) as f64;
        let Ok(lines) = solid.slice(height) else {
            return Ok(None);
        };
        let path = |line: Vec<[f64; 2]>| -> PathD {
            line.into_iter().map(|[x, y]| FlatPoint { x, y }).collect()
        };
        let lines: PathsD = lines.into_iter().map(path).collect();
        let here = areas(
            &union_subjects_d(&lines, FillRule::Positive, DECIMALS),
            height,
        );
        found.areas += here.len();
        for (number, area) in here.iter().enumerate() {
            check()?;
            found.look(area, line);
            let mut others = here.iter().enumerate();
            let alone = others
                .all(|(other, area_there)| other == number || apart(&area.spot, &area_there.spot));
            // One area over one other is just a part that goes on somewhere else.
            let several = here.len() > 1 && !below.is_empty();
            if several && alone && below.iter().all(|under| apart(&area.spot, &under.spot)) {
                found.floating.push(area.spot);
            }
        }
        below = here;
    }
    Ok(Some(found))
}

impl Sections {
    fn look(&mut self, area: &Area, line: f64) {
        let half = (line - SPARE) / 2.0;
        if half <= 0.0 {
            return;
        }
        let core = area.grown(-half);
        if core.is_empty() {
            self.narrow.push(area.spot);
            return;
        }
        // What grows back is everything that's wide enough. It grows a little further than it
        // was, or every sharp corner would be left over.
        let wide = grown(&core, 2.0 * half);
        let left = difference_d(&area.outlines, &wide, FillRule::Positive, DECIMALS);
        let left = areas(&left, area.spot.height);
        let left = left.into_iter().map(|piece| piece.spot);
        self.thin
            .extend(left.filter(|spot| spot.area > (2.0 * half).powi(2)));
    }
}
