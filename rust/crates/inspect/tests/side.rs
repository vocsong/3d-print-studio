//! Sides of shapes whose sizes are known because they were made with them.

use glam::{DMat3, DVec3};
use std::{
    f64::consts::{PI, TAU},
    sync::Arc,
};
use studio_edit::{build, build_exact, mesh_of};
use studio_inspect::{Between, Form, MeshSide, Near, Side, compare, side, snap};
use studio_manifold::{Operation, Solid};
use studio_mesh::{Mesh, Surface, Transform, Unit};
use studio_reference::repository;
use studio_scene::{Base, EdgeKind, Edges, Holes, Recipe};

#[track_caller]
fn close(got: f64, want: f64, room: f64) {
    assert!((got - want).abs() <= room, "got {got}, want {want}");
}

fn placed(turn: DMat3, by: [f64; 3]) -> Transform {
    let rows = [0, 1, 2].map(|row| {
        let row_of = turn.row(row);
        [row_of.x, row_of.y, row_of.z, by[row]]
    });
    Transform::new(rows).unwrap()
}

/// Unchanged, turned and moved, mirrored, and twice as large.
fn placements() -> [(Transform, f64); 4] {
    let turn = DMat3::from_axis_angle(DVec3::new(1.0, 2.0, -0.5).normalize(), 1.1);
    let mirror = DMat3::from_diagonal(DVec3::new(-1.0, 1.0, 1.0));
    [
        (Transform::IDENTITY, 1.0),
        (placed(turn, [120.0, 90.0, 40.0]), 1.0),
        (placed(turn * mirror, [100.0, 0.0, 0.0]), 1.0),
        (placed(turn * 2.0, [0.0, 0.0, 200.0]), 2.0),
    ]
}

/// The same shape as made by both libraries. They cut up round sides differently.
fn meshes(recipe: &Recipe) -> [Arc<Surface>; 2] {
    let exact = build_exact(recipe).unwrap();
    [build(recipe).unwrap(), mesh_of(&exact[0]).unwrap()]
        .map(|mesh| Arc::new(Surface::new(Arc::new(mesh))))
}

/// What's at every triangle, or at some all over a large mesh.
fn all(surface: &Surface, place: &Transform) -> Vec<(u32, Option<MeshSide>)> {
    let triangles = surface.mesh().triangles().len() as u32;
    // Not a multiple of anything in these meshes.
    let step = if triangles > 1000 { 53 } else { 1 };
    let some = (0..triangles).step_by(step);
    some.map(|t| (t, side(surface, t, place))).collect()
}

fn found(surface: &Surface, place: &Transform) -> Vec<MeshSide> {
    let all = all(surface, place).into_iter();
    all.filter_map(|(_, side)| side).collect()
}

fn block_with_holes() -> Recipe {
    Recipe {
        base: Base::Block {
            width: 40.0,
            depth: 30.0,
            height: 10.0,
        },
        edges: Some(Edges {
            kind: EdgeKind::Round,
            size: 4.0,
        }),
        holes: vec![Holes {
            start: [12.0, 14.0, -1.0],
            direction: [0.0, 0.0, 1.0],
            diameter: 5.2,
            depth: 12.0,
            count: 2,
            step: [16.0, 0.0, 0.0],
        }],
    }
}

#[test]
fn every_side_of_a_plate_is_known() {
    let recipe = block_with_holes();
    let flat = 40.0 * 30.0 - (4.0 - PI) * 16.0 - 2.0 * PI * 2.6 * 2.6;
    let mut kinds = [0; 6];
    for surface in meshes(&recipe) {
        for (place, scale) in placements() {
            let to = |point: [f64; 3]| DVec3::from(place.apply(point));
            let up = (to([0.0, 0.0, 1.0]) - to([0.0; 3])) / scale;
            for (triangle, found) in all(&surface, &place) {
                let found = found.unwrap_or_else(|| panic!("nothing at triangle {triangle}"));
                let area = found.side.area / (scale * scale);
                // Where the triangle is on the part itself.
                let corners = surface.corners(triangle, &Transform::IDENTITY);
                let own = corners.map(DVec3::from);
                let own_middle = (own[0] + own[1] + own[2]) / 3.0;
                match found.side.form {
                    Form::Round {
                        axis,
                        middle,
                        radius,
                        length,
                        whole,
                        hollow,
                    } => {
                        close(DVec3::from(axis).dot(up).abs(), 1.0, 1e-9);
                        close(length / scale, 10.0, 1e-4);
                        let (wide, kind) = if hollow { (2.6, 0) } else { (4.0, 1) };
                        close(radius / scale, wide, 1e-3);
                        assert_eq!(whole, hollow, "a rounding goes only a quarter around");
                        let inner = own_middle.x > 8.0 && own_middle.x < 32.0;
                        assert_eq!(hollow, inner && (own_middle.y - 14.0).abs() < 3.0);
                        // The middle is where the hole was drilled, or a rounding's own middle.
                        let near = |low: f64, high: f64, at: f64| {
                            if at < (low + high) / 2.0 { low } else { high }
                        };
                        let x = if hollow {
                            near(12.0, 28.0, own_middle.x)
                        } else {
                            near(4.0, 36.0, own_middle.x)
                        };
                        let y = if hollow {
                            14.0
                        } else {
                            near(4.0, 26.0, own_middle.y)
                        };
                        let away = DVec3::from(middle).distance(to([x, y, 5.0]));
                        assert!(away / scale < 2e-3, "{middle:?} is {away} off");
                        let around = if hollow { 2.0 * PI } else { PI / 2.0 };
                        close(area, around * wide * 10.0, 0.7);
                        kinds[kind] += 1;
                    }
                    Form::Flat { facing, middle, .. } => {
                        let level = DVec3::from(facing).dot(up);
                        if level.abs() > 0.9 {
                            close(level.abs(), 1.0, 1e-9);
                            // Straight out, whichever way it was turned or mirrored.
                            assert_eq!(level > 0.0, own_middle.z > 5.0);
                            close(area, flat, 1.0);
                            kinds[if level > 0.0 { 2 } else { 3 }] += 1;
                        } else {
                            let long = own_middle.y < 0.1 || own_middle.y > 29.9;
                            close(area, if long { 320.0 } else { 220.0 }, 0.01);
                            let outward = DVec3::from(middle) - to([20.0, 15.0, 5.0]);
                            assert!(DVec3::from(facing).dot(outward) > 0.0);
                            kinds[if long { 4 } else { 5 }] += 1;
                        }
                        assert!(!found.outline.is_empty());
                    }
                    Form::Other => panic!("a mesh can't say that"),
                }
            }
        }
    }
    assert!(kinds.iter().all(|kind| *kind > 0), "{kinds:?}");
}

#[test]
fn rods_and_rings_are_as_wide_as_they_were_made() {
    let recipe = Recipe::new(Base::Spacer {
        diameter: 12.0,
        hole: 5.0,
        height: 6.0,
    });
    for surface in meshes(&recipe) {
        let mut widths = Vec::new();
        for found in found(&surface, &Transform::IDENTITY) {
            if let Form::Round { radius, hollow, .. } = found.side.form {
                close(radius, if hollow { 2.5 } else { 6.0 }, 1e-3);
                // All the way around, so its outline is the two rims.
                let segments = found.outline.len();
                assert!(segments >= 40 && segments.is_multiple_of(2), "{segments}");
                widths.push(hollow);
            }
        }
        assert!(widths.contains(&true) && widths.contains(&false));
    }
}

/// Some programs write files with only two decimals.
#[test]
fn a_hole_is_found_although_its_corners_were_rounded() {
    for surface in meshes(&block_with_holes()) {
        let mesh = surface.mesh();
        let rounded =
            |corner: &[f32; 3]| corner.map(|part| (f64::from(part) * 100.0).round() / 100.0);
        let corners: Vec<_> = mesh.vertices().iter().map(rounded).collect();
        let surface = Surface::new(Arc::new(Mesh::new(&corners, mesh.triangles()).unwrap()));
        let (mut walls, mut found) = (0, 0);
        for triangle in 0..surface.mesh().triangles().len() as u32 {
            let corners = surface.corners(triangle, &Transform::IDENTITY);
            let near = |[x, y, _]: [f64; 3]| {
                let away = |middle: f64| (x - middle).hypot(y - 14.0);
                (away(12.0).min(away(28.0)) - 2.6).abs() < 0.02
            };
            let level = corners.iter().all(|corner| corner[2] == corners[0][2]);
            if level || !corners.into_iter().all(near) {
                continue;
            }
            walls += 1;
            let side = side(&surface, triangle, &Transform::IDENTITY);
            if let Some(Form::Round { radius, whole, .. }) = side.map(|side| side.side.form) {
                close(radius, 2.6, 0.005);
                assert!(whole);
                found += 1;
            }
        }
        assert!(walls > 80 && found == walls, "{found} of {walls}");
        println!("{walls} triangles in the walls of two holes");
    }
}

/// A surface through these heights, one square of two triangles for each step.
fn sheet(side: u32, step: f64, height: impl Fn(f64, f64) -> f64) -> Surface {
    let mut corners = Vec::new();
    let half = f64::from(side) * step / 2.0;
    for (i, j) in (0..=side).flat_map(|i| (0..=side).map(move |j| (i, j))) {
        let (x, y) = (f64::from(i) * step - half, f64::from(j) * step - half);
        corners.push([x, y, height(x, y)]);
    }
    let mut triangles = Vec::new();
    for (i, j) in (0..side).flat_map(|i| (0..side).map(move |j| (i, j))) {
        let at = |i: u32, j: u32| i * (side + 1) + j;
        triangles.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
        triangles.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
    }
    Surface::new(Arc::new(Mesh::new(&corners, &triangles).unwrap()))
}

#[test]
fn what_bends_another_way_is_neither_flat_nor_round() {
    // Part of a very large ball, a saddle, and gentle waves, all in fine triangles.
    let ball = |x: f64, y: f64| (50.0f64.powi(2) - x * x - y * y).sqrt();
    let saddle = |x: f64, y: f64| x * y / 60.0;
    let waves = |x: f64, y: f64| (x / 7.0).sin() * (y / 9.0).cos() * 2.0;
    let sheets = [
        sheet(40, 0.5, ball),
        sheet(40, 0.5, saddle),
        sheet(40, 0.5, waves),
    ];
    for (number, surface) in sheets.iter().enumerate() {
        let looked = all(surface, &Transform::IDENTITY).len();
        let found = found(surface, &Transform::IDENTITY);
        let round = |found: &&MeshSide| matches!(found.side.form, Form::Round { .. });
        assert_eq!(found.iter().filter(round).count(), 0, "{number}");
        // Waves really are flat for a moment here and there.
        let flat = found.len();
        assert!(flat * 20 < looked, "sheet {number}: {flat} of {looked}");
    }

    // An oval tube is nearly round in some places.
    let rod = Recipe::new(Base::Cylinder {
        diameter: 20.0,
        height: 20.0,
    });
    let oval = |wide: f64| placed(DMat3::from_diagonal(DVec3::new(wide, 1.0, 1.0)), [0.0; 3]);
    let bulb = Recipe::new(Base::Sphere { diameter: 20.0 });
    let ovals = [
        1.02, 1.05, 1.1, 1.3, 1.7, 2.0, 2.5, 3.0, 4.0, 5.0, 7.0, 9.0, 15.0,
    ];
    let ovals = ovals.into_iter().map(|wide| (rod.clone(), wide));
    for (recipe, wide) in ovals.chain([(bulb, 1.0)]) {
        let place = oval(wide);
        for surface in meshes(&recipe) {
            for found in found(&surface, &place) {
                let Form::Flat { facing, .. } = found.side.form else {
                    panic!("{:?}", found.side);
                };
                // Only the ends of the tube. The ball has nothing flat.
                let end = facing[2].abs() > 0.999 && wide > 1.0;
                // A very flat oval has long sides that are flat enough, and a few strips with
                // sharp edges at its tips.
                assert!(end || wide > 3.0, "{wide} {facing:?}");
            }
        }
    }
}

/// Turned on a lathe: goes through these points, each as far from the middle and as high as it
/// says, with this many sides.
fn turned(profile: &[[f64; 2]], sides: u32) -> Surface {
    let (mut corners, mut triangles) = (Vec::new(), Vec::new());
    for [out, up] in profile {
        for side in 0..sides {
            let (sin, cos) = (f64::from(side) * TAU / f64::from(sides)).sin_cos();
            corners.push([out * cos, out * sin, *up]);
        }
    }
    let at = |ring: usize, side: u32| ring as u32 * sides + side % sides;
    for ring in 1..profile.len() {
        for side in 0..sides {
            let [a, b] = [at(ring - 1, side), at(ring - 1, side + 1)];
            let [c, d] = [at(ring, side + 1), at(ring, side)];
            // At the middle, all corners of a ring are at one place.
            if profile[ring - 1][0] > 0.0 {
                triangles.push([a, b, c]);
            }
            if profile[ring][0] > 0.0 {
                triangles.push([a, c, d]);
            }
        }
    }
    // Flat ends, unless it already comes together there.
    for (ring, up) in [(0, false), (profile.len() - 1, true)] {
        if profile[ring][0] > 0.0 {
            let fan = (2..sides).map(|side| [at(ring, 0), at(ring, side - 1), at(ring, side)]);
            triangles.extend(fan.map(|[a, b, c]| if up { [a, b, c] } else { [a, c, b] }));
        }
    }
    let mesh = Mesh::new(&corners, &triangles).unwrap();
    assert!(mesh.report().volume.is_some(), "{:?}", mesh.report());
    Surface::new(Arc::new(mesh))
}

/// A ball the way OpenSCAD makes it. Its rings start half a step from the ends.
fn ball(across: f64, sides: u32) -> Surface {
    let rings = sides.div_ceil(2);
    let ring = |n: u32| {
        let (sin, cos) = (PI * (f64::from(n) + 0.5) / f64::from(rings)).sin_cos();
        [across / 2.0 * sin, -across / 2.0 * cos]
    };
    turned(&(0..rings).map(ring).collect::<Vec<_>>(), sides)
}

fn ring(across: f64, thick: f64, around: u32, sides: u32) -> Surface {
    let place = |i: u32, j: u32| {
        let turn = |step: u32, steps: u32| f64::from(step) * TAU / f64::from(steps);
        let (a, b) = (turn(i, around), turn(j, sides));
        let out = across / 2.0 + thick / 2.0 * b.cos();
        [out * a.cos(), out * a.sin(), thick / 2.0 * b.sin()]
    };
    let corners = (0..around * sides).map(|n| place(n / sides, n % sides));
    let at = |i: u32, j: u32| i % around * sides + j % sides;
    let triangles = (0..around * sides).flat_map(|n| {
        let (i, j) = (n / sides, n % sides);
        let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
        [[a, b, c], [a, c, d]]
    });
    let corners: Vec<_> = corners.collect();
    Surface::new(Arc::new(
        Mesh::new(&corners, &triangles.collect::<Vec<_>>()).unwrap(),
    ))
}

/// What's said about up to this many triangles, spread over all of them.
fn told(surface: &Surface, most: u32) -> Vec<(u32, Option<Side>)> {
    let triangles = surface.mesh().triangles().len() as u32;
    // If only some come up, they shouldn't all be the same corner of a pattern.
    let step = triangles.div_ceil(most);
    let step = if step > 1 { step | 1 } else { 1 };
    let look = |t| side(surface, t, &Transform::IDENTITY).map(|found| found.side);
    let some = (0..triangles).step_by(step as usize);
    some.map(|t| (t, look(t))).collect()
}

fn is_round(side: &Side) -> bool {
    matches!(side.form, Form::Round { .. })
}

#[test]
fn balls_rings_and_cones_are_neither_round_nor_flat() {
    let level =
        |side: &Side| matches!(side.form, Form::Flat { facing, .. } if facing[2].abs() > 0.999);
    for (across, all) in [
        (2.0, &[12, 30, 90][..]),
        (5.0, &[10, 20, 60]),
        (20.0, &[12, 24, 48]),
        (80.0, &[16, 90]),
    ] {
        for &sides in all {
            let told = told(&ball(across, sides), 16).into_iter();
            for found in told.filter_map(|(_, found)| found) {
                assert!(
                    level(&found),
                    "a ball of {across} with {sides} sides: {found:?}"
                );
            }
        }
    }
    for (across, thick, around, sides) in [
        (24.0, 4.0, 24, 12),
        (24.0, 4.0, 30, 30),
        (24.0, 4.0, 48, 24),
        (100.0, 30.0, 64, 16),
        (12.0, 1.0, 20, 40),
        (60.0, 3.0, 90, 10),
    ] {
        for (_, found) in told(&ring(across, thick, around, sides), 16) {
            assert_eq!(
                found, None,
                "a ring of {across} and {thick}: {around} by {sides}"
            );
        }
    }
    for sides in [10, 12, 16, 24, 48, 64, 128] {
        for (wide, narrow, high) in [(10.0, 0.0, 12.0), (10.0, 4.0, 12.0), (20.0, 19.0, 3.0)] {
            for (_, found) in told(&turned(&[[wide, 0.0], [narrow, high]], sides), 16) {
                let end = found.is_none_or(|found| level(&found));
                assert!(
                    end,
                    "a cone from {wide} to {narrow} with {sides} sides: {found:?}"
                );
            }
        }
    }
}

#[test]
fn a_rod_stays_round_whatever_its_ends_look_like() {
    let dome = |out: f64, from: f64| {
        let step = move |n: u32| {
            let (sin, cos) = (f64::from(n) * PI / 24.0).sin_cos();
            [out * cos, from + out * sin]
        };
        (0..=12)
            .map(step)
            .map(|[out, up]| [if out < 1e-9 { 0.0 } else { out }, up])
    };
    let rounded = |out: f64, from: f64, size: f64| {
        let step = move |n: u32| {
            let (sin, cos) = (f64::from(n) * PI / 12.0).sin_cos();
            [out - size + size * cos, from + size * sin]
        };
        (0..=6).map(step)
    };
    let start = [[5.0, 0.0]];
    let profiles: [(&str, Vec<[f64; 2]>, f64); 5] = [
        ("plain", vec![[5.0, 0.0], [5.0, 20.0]], 20.0),
        (
            "with a dome",
            start.into_iter().chain(dome(5.0, 20.0)).collect(),
            20.0,
        ),
        (
            "with a tip",
            vec![[5.0, 0.0], [5.0, 20.0], [0.0, 38.0]],
            20.0,
        ),
        (
            "with a chamfer",
            vec![[4.0, 0.0], [5.0, 1.0], [5.0, 20.0], [4.0, 21.0]],
            19.0,
        ),
        (
            "with a rounded end",
            start.into_iter().chain(rounded(5.0, 20.0, 2.0)).collect(),
            20.0,
        ),
    ];
    for (name, profile, long) in &profiles {
        for sides in [12, 24, 60, 200] {
            let surface = turned(profile, sides);
            let mut round = 0;
            let mut wall = 0;
            for triangle in 0..surface.mesh().triangles().len() as u32 {
                let corners = surface.corners(triangle, &Transform::IDENTITY);
                let on_it = corners
                    .iter()
                    .all(|[x, y, _]| (x.hypot(*y) - 5.0).abs() < 1e-4);
                let upright = facing(corners).z.abs() < 1e-6;
                wall += u32::from(on_it && upright);
                if triangle % (sides / 6) != 0 {
                    continue;
                }
                let found = side(&surface, triangle, &Transform::IDENTITY);
                let found = found.map(|found| found.side);
                if !(on_it && upright) {
                    assert!(
                        !found.is_some_and(|found| is_round(&found)),
                        "{name}, {sides} sides: {found:?}"
                    );
                    continue;
                }
                let Some(Side {
                    form:
                        Form::Round {
                            radius,
                            length,
                            whole,
                            hollow,
                            ..
                        },
                    area,
                }) = found
                else {
                    panic!("{name}, {sides} sides: {found:?}");
                };
                close(radius, 5.0, 1e-4);
                close(length, *long, 1e-4);
                assert!(whole && !hollow);
                let around = 10.0 * f64::from(sides) * (PI / f64::from(sides)).sin();
                close(area, around * long, 0.01);
                round += 1;
            }
            assert!(wall == sides * 2 && round > 5, "{name}: {round} of {wall}");
        }
    }
}

fn facing(corners: [[f64; 3]; 3]) -> DVec3 {
    let [a, b, c] = corners.map(DVec3::from);
    (b - a).cross(c - a).normalize_or_zero()
}

/// A rod that stands up, cut by blocks.
fn milled(across: f64, sides: i32, blocks: &[([f64; 3], [f64; 3])]) -> Surface {
    let mut rod = Solid::cylinder(20.0, across / 2.0, sides).unwrap();
    for (low, size) in blocks {
        let block = Solid::cuboid(*size).unwrap().translate(*low).unwrap();
        rod = Solid::combine(Operation::Subtract, &[rod, block]).unwrap();
    }
    Surface::new(Arc::new(Mesh::from_solid(&rod).unwrap()))
}

#[test]
fn a_flat_place_on_a_shaft_is_flat_and_the_rest_is_round() {
    for sides in [24, 48, 64, 100] {
        // A D-shaft: 8 mm across, cut off 3 mm from the middle.
        let surface = milled(8.0, sides, &[([3.0, -9.0, -1.0], [9.0, 18.0, 22.0])]);
        let half = 7f64.sqrt();
        let around = 2.0 * PI - 2.0 * half.atan2(3.0);
        let mut kinds = [0; 2];
        for (triangle, found) in told(&surface, 1000) {
            let out = facing(surface.corners(triangle, &Transform::IDENTITY));
            if out.z.abs() > 0.5 {
                continue;
            }
            let found = found.unwrap_or_else(|| panic!("{sides} sides, triangle {triangle}"));
            if out.x > 0.9999 {
                let Form::Flat { facing, .. } = found.form else {
                    panic!("{sides} sides: {found:?}");
                };
                close(facing[0], 1.0, 1e-9);
                close(found.area, 2.0 * half * 20.0, 2.0);
                kinds[0] += 1;
            } else {
                let Form::Round { radius, whole, .. } = found.form else {
                    panic!("{sides} sides: {found:?}");
                };
                close(radius, 4.0, 5e-3);
                assert!(!whole, "it's flat on one side");
                // The strips are a little narrower than the arc.
                close(found.area, around * 4.0 * 20.0, 1.5);
                kinds[1] += 1;
            }
        }
        assert!(kinds[0] > 0 && kinds[1] > 20, "{kinds:?}");
    }

    // A square bar whose corners are turned round: four flat sides, and a bit of a circle at each
    // corner.
    let cut = |x: f64, y: f64| ([x, y, -1.0], [20.0, 20.0, 22.0]);
    let blocks = [
        cut(6.0, -10.0),
        cut(-26.0, -10.0),
        cut(-10.0, 6.0),
        cut(-10.0, -26.0),
    ];
    let surface = milled(13.2, 64, &blocks);
    let flat = 2.0 * (6.6f64.powi(2) - 36.0).sqrt() * 20.0;
    let mut kinds = [0; 2];
    for (triangle, found) in told(&surface, 500) {
        let out = facing(surface.corners(triangle, &Transform::IDENTITY));
        if out.z.abs() > 0.5 {
            continue;
        }
        if out.x.abs().max(out.y.abs()) > 0.9999 {
            let found = found.unwrap();
            assert!(matches!(found.form, Form::Flat { .. }), "{found:?}");
            close(found.area, flat, 1.0);
            kinds[0] += 1;
        } else if let Some(found) = found {
            let Form::Round { radius, whole, .. } = found.form else {
                panic!("{found:?}");
            };
            close(radius, 6.6, 5e-3);
            let corner = 2.0 * (6.0 / 6.6f64).asin() - PI / 2.0;
            assert!(!whole);
            close(found.area, corner * 6.6 * 20.0, 5.0);
            kinds[1] += 1;
        }
    }
    assert!(kinds[0] >= 8, "{kinds:?}");
    println!("{kinds:?}");
}

#[test]
fn a_slot_in_a_ring_keeps_it_from_going_all_around() {
    for (wide, whole) in [(0.0, true), (0.3, false), (3.0, false)] {
        let mut blocks = vec![];
        if wide > 0.0 {
            blocks.push(([0.0, -wide / 2.0, -1.0], [30.0, wide, 22.0]));
        }
        let surface = milled(40.0, 72, &blocks);
        let round = told(&surface, 100)
            .into_iter()
            .filter_map(|(_, found)| found);
        let round = round.filter(is_round);
        let mut count = 0;
        for found in round {
            let Form::Round { whole: all, .. } = found.form else {
                unreachable!();
            };
            assert_eq!(all, whole, "a slot of {wide} mm");
            count += 1;
        }
        assert!(count > 40, "{count}");
    }
}

#[test]
fn a_flat_sheet_is_one_side_however_fine_it_is() {
    let surface = sheet(40, 0.5, |x, y| 0.3 * x - 0.2 * y);
    let facing = DVec3::new(-0.3, 0.2, 1.0);
    for (_, found) in all(&surface, &Transform::IDENTITY) {
        let found = found.unwrap();
        close(found.side.area, 400.0 * facing.length(), 1e-3);
        let Form::Flat { facing: way, .. } = found.side.form else {
            panic!("{found:?}");
        };
        close(DVec3::from(way).dot(facing.normalize()), 1.0, 1e-9);
        assert_eq!(found.outline.len(), 160);
    }
}

fn cube() -> Surface {
    let path = repository().join("rust/reference/inputs/cube-binary.stl");
    let mesh = Mesh::from_stl(&std::fs::read(path).unwrap(), Unit::Millimetre);
    Surface::new(Arc::new(mesh.unwrap()))
}

/// The triangle that a point is on.
fn under(surface: &Surface, at: [f64; 3]) -> u32 {
    let near = |triangle: &u32| {
        let corners = surface.corners(*triangle, &Transform::IDENTITY);
        let [a, b, c] = corners.map(DVec3::from);
        let (at, all) = (DVec3::from(at), (b - a).cross(c - a).length());
        // The three triangles from it to the sides fill the whole one exactly.
        let part = |a: DVec3, b: DVec3| (a - at).cross(b - at).length();
        (part(a, b) + part(b, c) + part(c, a) - all).abs() < 1e-6 * all
    };
    let mut triangles = 0..surface.mesh().triangles().len() as u32;
    triangles.find(near).unwrap()
}

#[test]
fn clicks_find_corners_and_edges_nearby() {
    let surface = cube();
    let size = surface.mesh().bounds().max[0];
    let look = |at: [f64; 3], reach: f64| {
        let triangle = under(&surface, at);
        snap(&surface, triangle, at, reach, &Transform::IDENTITY)
    };
    let high = surface.mesh().bounds().max[2];
    let share = |part: f64| size * part;
    // Close to a corner, to an edge, and to neither.
    let (at, near) = look([share(0.02), share(0.03), high], share(0.05));
    assert_eq!((at, near), ([0.0, 0.0, high], Near::Corner));
    let (at, near) = look([share(0.5), share(0.03), high], share(0.05));
    assert_eq!((at, near), ([share(0.5), 0.0, high], Near::Edge));
    let place = [share(0.5), share(0.3), high];
    assert_eq!(look(place, share(0.05)), (place, Near::Nothing));
    // Halfway along the line that cuts a flat side in two triangles there's nothing to find.
    for place in [
        [share(0.5), share(0.5), high],
        [share(0.51), share(0.5), high],
    ] {
        assert_eq!(look(place, share(0.05)), (place, Near::Nothing));
    }
    // A corner wins from an edge that's closer.
    let (at, near) = look([share(0.04), share(0.01), high], share(0.05));
    assert_eq!((at, near), ([0.0, 0.0, high], Near::Corner));

    // On a flat sheet of many triangles only the rim counts.
    let surface = sheet(10, 1.0, |_, _| 0.0);
    let look = |at: [f64; 3]| {
        let triangle = under(&surface, at);
        snap(&surface, triangle, at, 0.4, &Transform::IDENTITY)
    };
    assert_eq!(look([0.9, 1.1, 0.0]), ([0.9, 1.1, 0.0], Near::Nothing));
    assert_eq!(look([0.9, 4.8, 0.0]), ([0.9, 5.0, 0.0], Near::Edge));
    assert_eq!(look([4.8, 4.9, 0.0]), ([5.0, 5.0, 0.0], Near::Corner));
}

#[test]
fn two_sides_are_compared() {
    let flat = |facing: [f64; 3], middle: [f64; 3]| Side {
        area: 1.0,
        form: Form::Flat {
            facing: DVec3::from(facing).normalize().to_array(),
            middle,
            openings: None,
        },
    };
    let round = |axis: [f64; 3], middle: [f64; 3]| Side {
        area: 1.0,
        form: Form::Round {
            axis: DVec3::from(axis).normalize().to_array(),
            middle,
            radius: 2.0,
            length: 10.0,
            whole: true,
            hollow: true,
        },
    };
    let other = Side {
        area: 1.0,
        form: Form::Other,
    };
    let is = |one: &Side, two: &Side, want: Option<Between>| {
        for (a, b) in [(one, two), (two, one)] {
            match (compare(a, b), want) {
                (None, None) => {}
                (Some(got), Some(want)) => {
                    let numbers = |between: Between| match between {
                        Between::Sides(n) => (0, n),
                        Between::Angle(n) => (1, n),
                        Between::Middles(n) => (2, n),
                        Between::MiddleAndSide(n) => (3, n),
                    };
                    let ((a, got), (b, want)) = (numbers(got), numbers(want));
                    assert_eq!(a, b);
                    close(got, want, 1e-9);
                }
                (got, want) => panic!("{got:?} isn't {want:?}"),
            }
        }
    };
    let top = flat([0.0, 0.0, 1.0], [3.0, 4.0, 20.0]);
    let bottom = flat([0.0, 0.0, -1.0], [9.0, 1.0, 0.0]);
    is(&top, &bottom, Some(Between::Sides(20.0)));
    let wall = flat([1.0, 0.0, 0.0], [5.0, 5.0, 5.0]);
    is(&top, &wall, Some(Between::Angle(90.0)));
    let slope = flat([0.0, 1.0, 1.0], [0.0; 3]);
    is(&top, &slope, Some(Between::Angle(45.0)));
    is(&bottom, &slope, Some(Between::Angle(45.0)));
    let hole = round([0.0, 0.0, 1.0], [10.0, 10.0, 5.0]);
    let next = round([0.0, 0.0, -1.0], [13.0, 14.0, 50.0]);
    is(&hole, &next, Some(Between::Middles(5.0)));
    is(&hole, &wall, Some(Between::MiddleAndSide(5.0)));
    is(&hole, &top, None);
    is(&hole, &round([1.0, 0.0, 0.0], [0.0; 3]), None);
    is(&hole, &other, None);
}

#[test]
#[ignore = "measures speed, so run it on its own, with --release"]
fn a_click_on_a_large_model_is_answered_quickly() {
    // One flat side of 160,000 triangles, a block with a rounded edge of 100 strips next to it, and
    // something bent.
    let flat = sheet(283, 0.5, |_, _| 0.0);
    let round = sheet(283, 0.5, |x, _| (10_000.0 - x * x).sqrt());
    let waves = sheet(283, 0.5, |x, y| (x / 7.0).sin() * (y / 9.0).cos() * 2.0);
    let rod = [0.0, 20.0, 20.0].map(|up| [5.0, up]);
    for (name, surface) in [
        ("flat", flat),
        ("round", round),
        ("waves", waves),
        ("a ball", ball(100.0, 400)),
        ("a ring", ring(100.0, 30.0, 400, 200)),
        ("a fine ring", ring(100.0, 30.0, 1396, 710)),
        ("a rod", turned(&rod[..2], 2_000)),
        ("a coarse ball", ball(100.0, 24)),
    ] {
        let mesh = Arc::new(surface.mesh().clone());
        let triangles = mesh.triangles().len();
        let started = std::time::Instant::now();
        let surface = Surface::new(mesh);
        let ready = started.elapsed();
        let mut slowest = std::time::Duration::ZERO;
        for step in 0..20 {
            let triangle = ((triangles / 20 * step + 283) % triangles) as u32;
            let started = std::time::Instant::now();
            let found = side(&surface, triangle, &Transform::IDENTITY);
            slowest = slowest.max(started.elapsed());
            if step == 10 {
                println!("{name}: {:?}", found.map(|found| found.side.form));
            }
        }
        println!(
            "{name}, {triangles} triangles: {ready:.0?} to get ready, {slowest:.0?} at most for a click"
        );
        assert!(slowest.as_secs() < 3);
    }
}
