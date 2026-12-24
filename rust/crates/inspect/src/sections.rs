//! Level cuts through a part, to find what's thinner than a printed line, and what has nothing
//! under it. Also what two parts have in common.

use crate::{
    distance::{facing, from_triangle, middle},
    groups::Groups,
    inside::turns,
    relation::{Point, Triangle},
    surface::Placed,
};
use clipper2_rust::{
    ClipType, EndType, FillRule, JoinType, PathD, PathsD, Point as FlatPoint, PolyTreeD,
    area_paths, boolean_op_tree_d, difference_d, get_bounds_paths, inflate_paths_d,
    union_subjects_d,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, f64::consts::PI, ops::ControlFlow};
use studio_manifold::Solid;
use studio_mesh::{Bounds, Mesh, Transform};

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
/// Room for rounding, for what reaches a cut.
const REACH: f64 = 0.001;
/// To see what starts between two cuts, it looks this much further on both sides. Otherwise
/// something that starts exactly at the height of a cut would belong to neither.
const FURTHER: f64 = 0.01;
/// What leans is somewhere else that much further. This is as far as it can be, in millimetres.
const LEANS: f64 = 0.2;
/// Two parts go into each other if a ball this wide, in millimetres, fits in what they have in
/// common. A round shape is made of flat sides, so a pin that fits its hole exactly still sticks
/// out here and there, and that's no more than this.
const THICK: f64 = 0.1;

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
    /// Areas with nothing below them in the cut before, and nothing beside them. That may be
    /// something that leans, or something that starts in between.
    pub floating: Vec<Spot>,
    /// Which of those do start in between.
    pub starts: Vec<Start>,
}

/// Something that begins above the bed, with nothing below it that it's joined to.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub lowest: [f64; 3],
    /// From there up to the cut that shows it.
    pub bounds: Bounds,
    /// The piece of the part that it belongs to.
    pub piece: Option<usize>,
}

/// A closed part where it stands.
pub struct Body {
    bounds: Bounds,
    solid: Solid,
}

impl Body {
    /// Both parts have to be this near each other for anything to be in both.
    pub fn is_near(one: &Bounds, other: &Bounds) -> bool {
        (0..3).all(|axis| one.min[axis] <= other.max[axis] && other.min[axis] <= one.max[axis])
    }

    /// `None` if it isn't closed, or some of its faces look the wrong way. Then there's no telling
    /// what's inside.
    pub fn new(mesh: &Mesh, place: &Transform) -> Option<Self> {
        let mesh = mesh.placed(place).ok()?;
        Some(Self {
            bounds: mesh.bounds(),
            solid: mesh.to_solid().ok()?,
        })
    }

    /// Where this one and another both are, if they do more than touch.
    pub fn shared<E>(
        &self,
        other: &Self,
        check: &dyn Fn() -> Result<(), E>,
    ) -> Result<Option<Bounds>, E> {
        let (one, two) = (&self.bounds, &other.bounds);
        let apart = |axis: usize| {
            one.max[axis].min(two.max[axis]) - one.min[axis].max(two.min[axis]) < THICK
        };
        if (0..3).any(apart) {
            return Ok(None);
        }
        check()?;
        let both = self.solid.inside(&other.solid);
        let Ok((corners, triangles)) = both.and_then(|both| both.mesh()) else {
            return Ok(None);
        };
        let lumps = Lumps::new(&corners, &triangles);
        let placed = |triangle: &[u32; 3]| triangle.map(|corner| lumps.corners[corner as usize]);
        let faces = Placed::with(triangles.iter().map(placed).collect());
        let mut shared: BTreeMap<usize, Bounds> = BTreeMap::new();
        for (number, (face, corners)) in faces.triangles.iter().zip(&triangles).enumerate() {
            if number.is_multiple_of(1024) {
                check()?;
            }
            let lump = lumps.of[corners[0] as usize];
            if !shared.contains_key(&lump) && has_room(face, &faces) {
                shared.insert(lump, lumps.bounds[&lump]);
            }
        }
        Ok(shared.into_values().reduce(|a, b| a.with(&b)))
    }

    /// What begins between two cuts, out of what the upper one shows in these places.
    fn starts(&self, from: f64, to: f64, spots: &[Spot]) -> Vec<Start> {
        let up = [0.0, 0.0, 1.0];
        let between = self.solid.split(up, from - FURTHER);
        let between = between.and_then(|(above, _)| above.split(up, to + FURTHER));
        let Ok((corners, triangles)) = between.and_then(|(_, below)| below.mesh()) else {
            return Vec::new();
        };
        let lumps = Lumps::new(&corners, &triangles);
        // Around the part of each lump that reaches the upper cut.
        let mut tops: BTreeMap<usize, Bounds> = BTreeMap::new();
        let mut lowest: BTreeMap<usize, Point> = BTreeMap::new();
        for (corner, lump) in lumps.corners.iter().zip(&lumps.of) {
            if corner[2] >= to - REACH {
                let place = at(*corner);
                let top = tops.entry(*lump).or_insert(place);
                *top = top.with(&place);
            }
            let low = lowest.entry(*lump).or_insert(*corner);
            if corner[2] < low[2] {
                *low = *corner;
            }
        }
        let holds = |top: &Bounds, spot: &Spot| {
            (0..2).all(|axis| {
                top.min[axis] - LEANS <= spot.low[axis] && spot.high[axis] <= top.max[axis] + LEANS
            })
        };
        let size = |bounds: &Bounds| bounds.size()[0] * bounds.size()[1];
        let mut found: BTreeMap<usize, Start> = BTreeMap::new();
        for spot in spots {
            let holding = tops.iter().filter(|(_, top)| holds(top, spot));
            let nearest = holding.min_by(|(_, a), (_, b)| size(a).total_cmp(&size(b)));
            let Some((lump, _)) = nearest else {
                continue;
            };
            let mut bounds = lumps.bounds[lump];
            if bounds.min[2] > from - FURTHER + REACH {
                bounds.max[2] = to.max(bounds.min[2]);
                let start = Start {
                    lowest: lowest[lump],
                    bounds,
                    piece: None,
                };
                found.insert(*lump, start);
            }
        }
        found.into_values().collect()
    }
}

fn at(place: Point) -> Bounds {
    Bounds {
        min: place,
        max: place,
    }
}

/// The separate lumps that a cut or shared shape falls into.
struct Lumps {
    corners: Vec<Point>,
    /// Which lump each corner is in.
    of: Vec<usize>,
    bounds: BTreeMap<usize, Bounds>,
}

impl Lumps {
    fn new(corners: &[[f32; 3]], triangles: &[[u32; 3]]) -> Self {
        let mut groups = Groups::new(corners.len());
        for [a, b, c] in triangles {
            groups.join(*a as usize, *b as usize);
            groups.join(*a as usize, *c as usize);
        }
        let corners: Vec<Point> = corners.iter().map(|corner| corner.map(f64::from)).collect();
        let of: Vec<_> = (0..corners.len())
            .map(|corner| groups.root(corner))
            .collect();
        let mut bounds: BTreeMap<usize, Bounds> = BTreeMap::new();
        for (corner, lump) in corners.iter().zip(&of) {
            let place = at(*corner);
            let around = bounds.entry(*lump).or_insert(place);
            *around = around.with(&place);
        }
        Self {
            corners,
            of,
            bounds,
        }
    }
}

/// Whether a ball of [`THICK`] fits in a closed shape so that it touches this face in the middle.
fn has_room(face: &Triangle, faces: &Placed) -> bool {
    let Some(facing) = facing(face) else {
        return false;
    };
    let (middle, radius) = (middle(face), THICK / 2.0);
    let ball: Point = std::array::from_fn(|axis| middle[axis] - facing[axis] * radius);
    let (low, high) = (ball.map(|v| v - radius), ball.map(|v| v + radius));
    let blocked = faces.boxes.meeting(low, high, &mut |number| {
        // The face itself is exactly as far as the ball reaches.
        if from_triangle(ball, &faces.triangles[number as usize]) < radius * 0.98 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    // If the shape is so thin that its other side is right behind this face, the ball is beyond it.
    blocked.is_continue() && turns(faces, false, ball, |_| true) > 0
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

/// What one cut shows.
#[derive(Clone)]
struct Cut {
    outlines: Vec<Vec<[f64; 2]>>,
    areas: Vec<Spot>,
    narrow: Vec<Spot>,
    thin: Vec<Spot>,
}

impl Cut {
    fn new<E>(
        outlines: Vec<Vec<[f64; 2]>>,
        height: f64,
        line: f64,
        check: &dyn Fn() -> Result<(), E>,
    ) -> Result<Self, E> {
        let path = |line: &Vec<[f64; 2]>| -> PathD {
            line.iter().map(|&[x, y]| FlatPoint { x, y }).collect()
        };
        let paths: PathsD = outlines.iter().map(path).collect();
        let joined = union_subjects_d(&paths, FillRule::Positive, DECIMALS);
        let mut cut = Self {
            outlines,
            areas: Vec::new(),
            narrow: Vec::new(),
            thin: Vec::new(),
        };
        for area in areas(&joined, height) {
            check()?;
            cut.look(&area, line);
            cut.areas.push(area.spot);
        }
        Ok(cut)
    }

    /// The same outlines at another height.
    fn moved(&self, height: f64) -> Self {
        let mut cut = self.clone();
        for spots in [&mut cut.areas, &mut cut.narrow, &mut cut.thin] {
            for spot in spots {
                spot.height = height;
            }
        }
        cut
    }

    /// Areas that are apart from all others here and from all areas below.
    fn floating(&self, below: &Self) -> Vec<Spot> {
        // One area over one other is just a part that goes on somewhere else.
        if self.areas.len() < 2 || below.areas.is_empty() {
            return Vec::new();
        }
        let alone = |(number, area): &(usize, &Spot)| {
            let mut others = self.areas.iter().enumerate();
            others.all(|(other, there)| other == *number || apart(area, there))
                && below.areas.iter().all(|under| apart(area, under))
        };
        let areas = self.areas.iter().enumerate().filter(alone);
        areas.map(|(_, area)| *area).collect()
    }
}

/// Cuts a part at heights that are evenly spread. `line` is how wide a printed line is. `None` if
/// it can't be cut.
pub fn sections<E>(
    body: &Body,
    line: f64,
    cuts: usize,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Option<Sections>, E> {
    let (bottom, tall) = (body.bounds.min[2], body.bounds.size()[2]);
    let height = |cut: usize| bottom + tall * cut as f64 / (cuts + 1) as f64;
    let mut found = Sections::default();
    let mut below: Option<Cut> = None;
    for cut in 1..=cuts {
        check()?;
        let Ok(outlines) = body.solid.slice(height(cut)) else {
            return Ok(None);
        };
        // Many parts are the same all the way up.
        let here = match &below {
            Some(below) if below.outlines == outlines => below.moved(height(cut)),
            _ => Cut::new(outlines, height(cut), line, check)?,
        };
        found.areas += here.areas.len();
        found.narrow.extend(&here.narrow);
        found.thin.extend(&here.thin);
        if let Some(below) = &below {
            let floating = here.floating(below);
            if !floating.is_empty() {
                let starts = body.starts(height(cut - 1), height(cut), &floating);
                found.starts.extend(starts);
                found.floating.extend(floating);
            }
        }
        below = Some(here);
    }
    Ok(Some(found))
}

impl Cut {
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
