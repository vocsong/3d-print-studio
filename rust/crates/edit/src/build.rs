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

fn minus(a: Solid, b: Solid) -> Result<Solid> {
    subtract(&[a, b])
}

fn plus(a: Solid, b: Solid) -> Result<Solid> {
    join(&[a, b])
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
    Ok(Solid::cylinder(depth, diameter / 2.0, sides)?.transform([x, y, z, start])?)
}

fn upright(x: f64, y: f64, z: f64, diameter: f64, height: f64, sides: i32) -> Result<Solid> {
    rod([x, y, z], UP, diameter, height, sides)
}

pub fn block(corner: [f64; 3], size: [f64; 3]) -> Result<Solid> {
    Ok(Solid::cuboid(size)?.translate(corner)?)
}

fn base(base: &Base) -> Result<Solid> {
    match *base {
        Base::Block {
            width,
            depth,
            height,
        } => Ok(Solid::cuboid([width, depth, height])?),
        Base::Cylinder { diameter, height } => upright(0.0, 0.0, 0.0, diameter, height, ROUND),
        Base::Sphere { diameter } => {
            let radius = diameter / 2.0;
            Ok(Solid::sphere(radius, BALL)?.translate([0.0, 0.0, radius])?)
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
            let mut tray = open_box(width, depth, height, wall)?;
            let space = (width - 2.0 * wall) / f64::from(dividers + 1);
            for divider in 0..dividers {
                let x = wall + f64::from(divider + 1) * space - wall / 2.0;
                let corner = [x, wall / 2.0, 0.0];
                tray = plus(tray, block(corner, [wall, depth - wall, height])?)?;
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
            let flat = Solid::cuboid([width, depth, wall])?;
            let tall = Solid::cuboid([width, wall, height])?;
            let through = wall + 2.0 * PAST;
            let middle = width / 2.0;
            let down = [middle, (depth + wall) / 2.0, -PAST];
            let back = [middle, -PAST, (height + wall) / 2.0];
            let body = minus(plus(flat, tall)?, rod(down, UP, hole, through, ROUND)?)?;
            minus(body, rod(back, [0.0, 1.0, 0.0], hole, through, ROUND)?)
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

fn open_box(width: f64, depth: f64, height: f64, wall: f64) -> Result<Solid> {
    let inside = [width - 2.0 * wall, depth - 2.0 * wall, height - wall + PAST];
    minus(
        Solid::cuboid([width, depth, height])?,
        block([wall; 3], inside)?,
    )
}

fn plate(
    width: f64,
    depth: f64,
    height: f64,
    hole: f64,
    places: impl IntoIterator<Item = [f64; 2]>,
) -> Result<Solid> {
    let drills = places
        .into_iter()
        .map(|[x, y]| upright(x, y, -PAST, hole, height + 2.0 * PAST, ROUND));
    let drills = drills.collect::<Result<Vec<_>>>()?;
    minus(Solid::cuboid([width, depth, height])?, join(&drills)?)
}

/// A peg and a ring side by side, flat on the bed. There are 4 mm between them, and the ring's
/// wall is at least 2 mm whatever the sizes.
fn fit_test(peg: f64, clearance: f64) -> Result<Solid> {
    const FOOT: f64 = 16.0;
    const THICK: f64 = 3.0;
    const TALL: f64 = 5.0;
    let round = |x, z, diameter, height| upright(x, 8.0, z, diameter, height, VERY_ROUND);
    // Adding hundredths in binary leaves a tiny error.
    let hole = ((peg + clearance) * 100.0).round() / 100.0;
    let stem = round(8.0, THICK - PAST, peg, TALL + PAST)?;
    let foot = plus(round(8.0, 0.0, FOOT, THICK)?, stem)?;
    let drill = round(28.0, -PAST, hole, THICK + 2.0 * PAST)?;
    let ring = minus(round(28.0, 0.0, FOOT, THICK)?, drill)?;
    plus(foot, ring)
}

fn with_edges(width: f64, depth: f64, height: f64, edges: Edges) -> Result<Solid> {
    let block = studio_cad::Solid::cuboid([width, depth, height])?;
    let shaped = match edges.kind {
        EdgeKind::Round => block.fillet_upright_edges(edges.size),
        EdgeKind::Bevel => block.chamfer_upright_edges(edges.size),
    };
    Ok(mesh_of(&shaped?)?.to_solid()?)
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
fn drill(target: Solid, holes: &Holes) -> Result<Solid> {
    let before = target.volume()?;
    let mut solids = vec![target];
    for number in 0..holes.count {
        let along = |axis: usize| holes.start[axis] + holes.step[axis] * f64::from(number);
        let start = std::array::from_fn(along);
        solids.push(rod(
            start,
            holes.direction,
            holes.diameter,
            holes.depth,
            ROUND,
        )?);
    }
    let result = subtract(&solids)?;
    need(
        removed_something(before, result.volume()?),
        "The holes don't touch the part.",
    )?;
    Ok(result)
}

pub fn removed_something(before: f64, after: f64) -> bool {
    after < before - (before * 1e-10).max(1e-10)
}

pub fn build(recipe: &Recipe) -> Result<Mesh> {
    recipe.check().map_err(EditError::new)?;
    let mut solid = match (&recipe.base, recipe.edges) {
        (
            Base::Block {
                width,
                depth,
                height,
            },
            Some(edges),
        ) => with_edges(*width, *depth, *height, edges)?,
        (shape, _) => base(shape)?,
    };
    for holes in &recipe.holes {
        solid = drill(solid, holes)?;
    }
    Ok(Mesh::from_solid(&solid)?)
}
