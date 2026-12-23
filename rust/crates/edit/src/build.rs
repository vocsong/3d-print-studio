//! Builds parts from their dimensions, and the simple shapes used to cut and join.

use crate::{EditError, Result, need};
use studio_manifold::{Operation, Solid};
use studio_mesh::Mesh;
use studio_scene::{Base, EdgeKind, Edges, Holes, Recipe};

/// How many flat sides stand in for a circle.
const ROUND: i32 = 64;
const BALL: i32 = 48;
/// A fit test has to be rounder than most things.
const VERY_ROUND: i32 = 128;
/// Cuts go a little past the surface, so no thin skin is left.
const PAST: f64 = 0.01;
const UP: [f64; 3] = [0.0, 0.0, 1.0];

impl From<studio_manifold::Error> for EditError {
    fn from(_: studio_manifold::Error) -> Self {
        Self::new("The calculation didn't finish.")
    }
}

impl From<studio_cad::CadError> for EditError {
    fn from(error: studio_cad::CadError) -> Self {
        Self::new(error.to_string())
    }
}

/// What parts are built with: triangles to print, or exact surfaces for other CAD programs. Every
/// part is described once, so both are the same part.
pub trait Shape: Sized {
    fn block(corner: [f64; 3], size: [f64; 3]) -> Result<Self>;
    /// A ball around `middle` that's going to have these holes.
    fn ball(radius: f64, middle: [f64; 3], holes: &[Holes]) -> Result<Self>;
    /// A round rod from `start` along `direction`. `sides` stand in for the circle, if it needs
    /// them.
    fn rod(
        start: [f64; 3],
        direction: [f64; 3],
        diameter: f64,
        depth: f64,
        sides: i32,
    ) -> Result<Self>;
    fn moved(self, by: [f64; 3]) -> Result<Self>;
    fn joined(parts: Vec<Self>) -> Result<Self>;
    /// The first without the others.
    fn subtracted(parts: Vec<Self>) -> Result<Self>;
    fn with_edges(width: f64, depth: f64, height: f64, edges: Edges) -> Result<Self>;
    fn volume_of(&self) -> Result<f64>;
}

impl Shape for Solid {
    fn block(corner: [f64; 3], size: [f64; 3]) -> Result<Self> {
        let solid = Self::cuboid(size)?;
        // Most start at zero, and moving by nothing would still round.
        if corner == [0.0; 3] {
            return Ok(solid);
        }
        Ok(solid.translate(corner)?)
    }

    fn ball(radius: f64, middle: [f64; 3], _: &[Holes]) -> Result<Self> {
        Self::sphere(radius, BALL)?.moved(middle)
    }

    fn rod(
        start: [f64; 3],
        direction: [f64; 3],
        diameter: f64,
        depth: f64,
        sides: i32,
    ) -> Result<Self> {
        need(length(direction) >= 1e-8, "It needs a direction.")?;
        let z = unit(direction);
        // Any direction that isn't nearly the same as `z` will do to find the other two.
        let mut aside = 0;
        for axis in 1..3 {
            if z[axis].abs() < z[aside].abs() {
                aside = axis;
            }
        }
        let mut seed = [0.0; 3];
        seed[aside] = 1.0;
        let x = unit(cross(seed, z));
        let y = cross(z, x);
        Ok(Self::cylinder(depth, diameter / 2.0, sides)?.transform([x, y, z, start])?)
    }

    fn moved(self, by: [f64; 3]) -> Result<Self> {
        Ok(self.translate(by)?)
    }

    fn joined(parts: Vec<Self>) -> Result<Self> {
        join(&parts)
    }

    fn subtracted(parts: Vec<Self>) -> Result<Self> {
        subtract(&parts)
    }

    fn with_edges(width: f64, depth: f64, height: f64, edges: Edges) -> Result<Self> {
        let Exact(solids) = Exact::with_edges(width, depth, height, edges)?;
        Ok(mesh_of(&solids[0])?.to_solid()?)
    }

    fn volume_of(&self) -> Result<f64> {
        Ok(self.volume()?)
    }
}

/// One exact solid, or several that don't touch.
pub struct Exact(pub Vec<studio_cad::Solid>);

impl Shape for Exact {
    fn block(corner: [f64; 3], size: [f64; 3]) -> Result<Self> {
        Self(vec![studio_cad::Solid::cuboid(size)?]).moved(corner)
    }

    fn ball(radius: f64, middle: [f64; 3], holes: &[Holes]) -> Result<Self> {
        let ball = studio_cad::Solid::sphere(radius)?;
        let [x, y, z] = seam_turn(radius, middle, holes);
        let rows = [0, 1, 2].map(|row| [x[row], y[row], z[row], middle[row]]);
        Ok(Self(vec![ball.placed(&rows)?]))
    }

    fn rod(
        start: [f64; 3],
        direction: [f64; 3],
        diameter: f64,
        depth: f64,
        _: i32,
    ) -> Result<Self> {
        need(length(direction) >= 1e-8, "It needs a direction.")?;
        let axis = unit(direction).map(|part| part * depth);
        let rod = studio_cad::Solid::cylinder(start, axis, diameter / 2.0)?;
        Ok(Self(vec![rod]))
    }

    fn moved(self, [x, y, z]: [f64; 3]) -> Result<Self> {
        let rows = [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]];
        let moved = self.0.iter().map(|solid| solid.placed(&rows));
        Ok(Self(moved.collect::<std::result::Result<_, _>>()?))
    }

    fn joined(parts: Vec<Self>) -> Result<Self> {
        let all: Vec<_> = parts.into_iter().flat_map(|part| part.0).collect();
        Ok(Self(studio_cad::Solid::join(&all)?))
    }

    fn subtracted(mut parts: Vec<Self>) -> Result<Self> {
        let tools: Vec<_> = parts.drain(1..).flat_map(|part| part.0).collect();
        let mut left = Vec::new();
        for solid in parts.into_iter().flat_map(|part| part.0) {
            let all: Vec<_> = std::iter::once(solid)
                .chain(tools.iter().cloned())
                .collect();
            left.extend(studio_cad::Solid::subtract(&all)?);
        }
        Ok(Self(left))
    }

    fn with_edges(width: f64, depth: f64, height: f64, edges: Edges) -> Result<Self> {
        let block = studio_cad::Solid::cuboid([width, depth, height])?;
        let shaped = match edges.kind {
            EdgeKind::Round => block.fillet_upright_edges(edges.size),
            EdgeKind::Bevel => block.chamfer_upright_edges(edges.size),
        };
        Ok(Self(vec![shaped?]))
    }

    fn volume_of(&self) -> Result<f64> {
        Ok(self.0.iter().map(studio_cad::Solid::volume).sum())
    }
}

pub fn join(solids: &[Solid]) -> Result<Solid> {
    Ok(Solid::combine(Operation::Join, solids)?)
}

/// The first without the others.
pub fn subtract(solids: &[Solid]) -> Result<Solid> {
    Ok(Solid::combine(Operation::Subtract, solids)?)
}

/// How much of the first is inside the second.
pub fn overlap(a: &Solid, b: &Solid) -> Result<f64> {
    Ok(a.inside(b)?.volume()?)
}

fn minus<S: Shape>(a: S, b: S) -> Result<S> {
    S::subtracted(vec![a, b])
}

fn plus<S: Shape>(a: S, b: S) -> Result<S> {
    S::joined(vec![a, b])
}

fn length(vector: [f64; 3]) -> f64 {
    vector.iter().map(|part| part * part).sum::<f64>().sqrt()
}

fn unit(vector: [f64; 3]) -> [f64; 3] {
    let length = length(vector);
    vector.map(|part| part / length)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// A round rod from `start` along `direction`.
pub fn rod(
    start: [f64; 3],
    direction: [f64; 3],
    diameter: f64,
    depth: f64,
    sides: i32,
) -> Result<Solid> {
    Shape::rod(start, direction, diameter, depth, sides)
}

fn upright<S: Shape>(x: f64, y: f64, z: f64, diameter: f64, height: f64, sides: i32) -> Result<S> {
    S::rod([x, y, z], UP, diameter, height, sides)
}

pub fn block(corner: [f64; 3], size: [f64; 3]) -> Result<Solid> {
    Ok(Solid::cuboid(size)?.translate(corner)?)
}

/// How to turn an exact ball before drilling these holes. Its surface is closed along a line from
/// pole to pole, and a file with a hole through that line can't be read back. A ball looks the same
/// however it's turned, so the line goes where it's furthest from any hole. Returns where its X, Y
/// and Z go.
fn seam_turn(radius: f64, middle: [f64; 3], holes: &[Holes]) -> [[f64; 3]; 3] {
    const TRIES: u32 = 400;
    let mut drills = Vec::new();
    for row in holes {
        let along = unit(row.direction);
        for number in 0..row.count {
            let start: [f64; 3] = std::array::from_fn(|axis| {
                row.start[axis] + row.step[axis] * f64::from(number) - middle[axis]
            });
            drills.push((start, along, row.diameter / 2.0));
        }
    }
    // How far the line stays from the nearest hole.
    let room = |[x, _, z]: &[[f64; 3]; 3]| {
        let places = (0..=16).map(|step| {
            let (up, out) = (std::f64::consts::PI * (f64::from(step) / 16.0 - 0.5)).sin_cos();
            [0, 1, 2].map(|axis| radius * (x[axis] * out + z[axis] * up))
        });
        let mut least = f64::INFINITY;
        for place in places {
            for (start, along, wide) in &drills {
                let away = [0, 1, 2].map(|axis| place[axis] - start[axis]);
                least = least.min(length(cross(away, *along)) - wide);
            }
        }
        least
    };
    let plain = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let (mut best, mut most) = (plain, room(&plain));
    for number in 0..TRIES {
        // Spread evenly over all directions, and never the same angle twice.
        if most > radius * 0.2 {
            break;
        }
        let number = f64::from(number);
        let up = 1.0 - 2.0 * (number + 0.5) / f64::from(TRIES);
        let (sin, cos) = (number * 2.399_963).sin_cos();
        let out = (1.0 - up * up).sqrt();
        let z = [out * cos, out * sin, up];
        let aside = if up.abs() < 0.9 { UP } else { [1.0, 0.0, 0.0] };
        let (first, second) = (unit(cross(aside, z)), cross(z, unit(cross(aside, z))));
        let (sin, cos) = (number * std::f64::consts::GOLDEN_RATIO).sin_cos();
        let x = [0, 1, 2].map(|axis| first[axis] * cos + second[axis] * sin);
        let turn = [x, cross(z, x), z];
        let found = room(&turn);
        if found > most {
            (best, most) = (turn, found);
        }
    }
    best
}

fn base<S: Shape>(base: &Base, holes: &[Holes]) -> Result<S> {
    match *base {
        Base::Block {
            width,
            depth,
            height,
        } => S::block([0.0; 3], [width, depth, height]),
        Base::Cylinder { diameter, height } => upright(0.0, 0.0, 0.0, diameter, height, ROUND),
        Base::Sphere { diameter } => {
            let radius = diameter / 2.0;
            S::ball(radius, [0.0, 0.0, radius], holes)
        }
        Base::OpenBox {
            width,
            depth,
            height,
            wall,
        } => open_box(width, depth, height, wall),
        Base::Tray {
            width,
            depth,
            height,
            wall,
            dividers,
        } => {
            let mut tray: S = open_box(width, depth, height, wall)?;
            let space = (width - 2.0 * wall) / f64::from(dividers + 1);
            for divider in 0..dividers {
                let x = wall + f64::from(divider + 1) * space - wall / 2.0;
                let corner = [x, wall / 2.0, 0.0];
                tray = plus(tray, S::block(corner, [wall, depth - wall, height])?)?;
            }
            Ok(tray)
        }
        Base::Bracket {
            width,
            depth,
            height,
            wall,
            hole,
        } => {
            let flat = S::block([0.0; 3], [width, depth, wall])?;
            let tall = S::block([0.0; 3], [width, wall, height])?;
            let through = wall + 2.0 * PAST;
            let middle = width / 2.0;
            let down = [middle, (depth + wall) / 2.0, -PAST];
            let back = [middle, -PAST, (height + wall) / 2.0];
            let body = minus(plus(flat, tall)?, S::rod(down, UP, hole, through, ROUND)?)?;
            minus(body, S::rod(back, [0.0, 1.0, 0.0], hole, through, ROUND)?)
        }
        Base::Spacer {
            diameter,
            hole,
            height,
        } => minus(
            upright(0.0, 0.0, 0.0, diameter, height, ROUND)?,
            upright(0.0, 0.0, -PAST, hole, height + 2.0 * PAST, ROUND)?,
        ),
        Base::MountingPlate {
            width,
            depth,
            height,
            hole,
            inset,
        } => {
            let sides = |size: f64| [inset, size - inset];
            let places = sides(width)
                .into_iter()
                .flat_map(|x| sides(depth).map(|y| [x, y]));
            plate(width, depth, height, hole, places)
        }
        Base::Label {
            width,
            depth,
            height,
            hole,
            inset,
        } => plate(width, depth, height, hole, [[inset, depth / 2.0]]),
        Base::FitTest { peg, clearance } => fit_test(peg, clearance),
    }
}

fn open_box<S: Shape>(width: f64, depth: f64, height: f64, wall: f64) -> Result<S> {
    let inside = [width - 2.0 * wall, depth - 2.0 * wall, height - wall + PAST];
    minus(
        S::block([0.0; 3], [width, depth, height])?,
        S::block([wall; 3], inside)?,
    )
}

fn plate<S: Shape>(
    width: f64,
    depth: f64,
    height: f64,
    hole: f64,
    places: impl IntoIterator<Item = [f64; 2]>,
) -> Result<S> {
    let drills = places
        .into_iter()
        .map(|[x, y]| upright(x, y, -PAST, hole, height + 2.0 * PAST, ROUND));
    let drills = drills.collect::<Result<Vec<_>>>()?;
    minus(
        S::block([0.0; 3], [width, depth, height])?,
        S::joined(drills)?,
    )
}

/// A peg and a ring side by side, flat on the bed. There are 4 mm between them, and the ring's
/// wall is at least 2 mm whatever the sizes.
fn fit_test<S: Shape>(peg: f64, clearance: f64) -> Result<S> {
    const FOOT: f64 = 16.0;
    const THICK: f64 = 3.0;
    const TALL: f64 = 5.0;
    let round = |x, z, diameter, height| upright::<S>(x, 8.0, z, diameter, height, VERY_ROUND);
    // Adding hundredths in binary leaves a tiny error.
    let hole = ((peg + clearance) * 100.0).round() / 100.0;
    let stem = round(8.0, THICK - PAST, peg, TALL + PAST)?;
    let foot = plus(round(8.0, 0.0, FOOT, THICK)?, stem)?;
    let drill = round(28.0, -PAST, hole, THICK + 2.0 * PAST)?;
    let ring = minus(round(28.0, 0.0, FOOT, THICK)?, drill)?;
    plus(foot, ring)
}

/// The triangles that stand in for an exact shape.
pub fn mesh_of(solid: &studio_cad::Solid) -> Result<Mesh> {
    let surface = solid.mesh()?;
    let triangles: Vec<_> = surface
        .triangles
        .iter()
        .map(|triangle| triangle.map(|corner| corner as u32))
        .collect();
    Ok(Mesh::new(&surface.vertices, &triangles)?)
}

/// Drills every hole of a pattern. Fails if that removes nothing.
fn drill<S: Shape>(target: S, holes: &Holes) -> Result<S> {
    let before = target.volume_of()?;
    let mut solids = vec![target];
    for number in 0..holes.count {
        let along = |axis: usize| holes.start[axis] + holes.step[axis] * f64::from(number);
        let start = std::array::from_fn(along);
        solids.push(S::rod(
            start,
            holes.direction,
            holes.diameter,
            holes.depth,
            ROUND,
        )?);
    }
    let result = S::subtracted(solids)?;
    need(
        removed_something(before, result.volume_of()?),
        "The holes don't touch the part.",
    )?;
    Ok(result)
}

pub fn removed_something(before: f64, after: f64) -> bool {
    after < before - (before * 1e-10).max(1e-10)
}

fn whole<S: Shape>(recipe: &Recipe) -> Result<S> {
    recipe.check().map_err(EditError::new)?;
    let mut solid = match (&recipe.base, recipe.edges) {
        (
            Base::Block {
                width,
                depth,
                height,
            },
            Some(edges),
        ) => S::with_edges(*width, *depth, *height, edges)?,
        (shape, _) => base(shape, &recipe.holes)?,
    };
    for holes in &recipe.holes {
        solid = drill(solid, holes)?;
    }
    Ok(solid)
}

pub fn build(recipe: &Recipe) -> Result<Mesh> {
    Ok(Mesh::from_solid(&whole(recipe)?)?)
}

/// The exact solids of a part. A fit test has two, other parts one, unless holes cut it up.
pub fn build_exact(recipe: &Recipe) -> Result<Vec<studio_cad::Solid>> {
    let Exact(solids) = whole(recipe)?;
    Ok(solids)
}
