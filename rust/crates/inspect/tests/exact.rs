//! Exact numbers, compared with the Python version's and with the sizes that parts were made with.

use glam::{DMat3, DVec3};
use std::{collections::BTreeMap, f64::consts::PI, fs, sync::Arc};
use studio_cad::Solid;
use studio_core::Store;
use studio_edit::{build, build_exact, mesh_of};
use studio_inspect::{Exact, Form, Side, exact, is_exact, side};
use studio_mesh::{Mesh, Role, Surface, Transform};
use studio_reference::{measures, repository};
use studio_scene::{Base, EdgeKind, Edges, Holes, LostPaint, Object, Recipe};
use studio_worker::{Limits, Worker};

#[track_caller]
fn close(got: f64, want: f64, room: f64) {
    let room = room * want.abs().max(1.0);
    assert!((got - want).abs() <= room, "got {got}, want {want}");
}

struct Library {
    store: Store,
    worker: Worker,
    _folder: tempfile::TempDir,
}

impl Library {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        Self {
            store: Store::open(folder.path()).unwrap(),
            worker: Worker {
                program: env!("CARGO_BIN_EXE_inspect-worker-for-tests").into(),
                limits: Limits::default(),
            },
            _folder: folder,
        }
    }

    fn add(&self, mut bytes: &[u8]) -> i64 {
        let staged = self.store.stage(&mut bytes, "x.brep", "solid").unwrap();
        self.store
            .save(|changes| changes.add_asset(&staged))
            .unwrap()
            .0
    }

    fn look(&self, object: &Object<i64>, triangle: [[f64; 3]; 3]) -> Result<Exact, String> {
        let found = exact(&self.store, &self.worker, object, triangle, || Ok(()));
        found.map_err(|error| error.to_string())
    }
}

fn part(mesh: &Mesh, place: Transform) -> Object<i64> {
    Object {
        id: 1,
        name: "Part".to_owned(),
        transform: place,
        mesh: 0,
        solid: None,
        report: mesh.report(),
        bounds: mesh.placed_bounds(&place).unwrap(),
        role: Role::Model,
        printable: true,
        filament: None,
        colour: None,
        face_filaments: BTreeMap::new(),
        support_paint: BTreeMap::new(),
        seam_paint: BTreeMap::new(),
        corner_colours: BTreeMap::new(),
        vendor_paint: BTreeMap::new(),
        vendor_role: None,
        lost_paint: LostPaint::default(),
        size_unknown: false,
        recipe: None,
        texture: None,
        group: None,
        import: None,
        source: None,
    }
}

/// The straight-out direction and the middle of a triangle.
fn facing([a, b, c]: [[f64; 3]; 3]) -> (DVec3, DVec3) {
    let [a, b, c] = [a, b, c].map(DVec3::from);
    ((b - a).cross(c - a).normalize(), (a + b + c) / 3.0)
}

#[test]
fn sizes_and_flat_sides_match_python() {
    let library = Library::new();
    let mut count = 0;
    for measured in measures().unwrap() {
        let folder = if measured.model.starts_with("solid-bounds") {
            "tests/fixtures"
        } else {
            "rust/reference/inputs"
        };
        let path = repository().join(folder).join(&measured.model);
        let solid = Solid::from_step(&fs::read(path).unwrap())
            .unwrap()
            .remove(0);
        let file = library.add(&solid.to_brep().unwrap());
        let mesh = mesh_of(&solid).unwrap();
        for place in &measured.places {
            let numbers: Vec<f64> = serde_json::from_value(place["matrix"].clone()).unwrap();
            let rows = [0, 1, 2].map(|row| numbers[row * 4..row * 4 + 4].try_into().unwrap());
            let mut object = part(&mesh, Transform::new(rows).unwrap());
            object.solid = Some(file);
            assert!(is_exact(&object));
            let surface = Surface::new(Arc::new(mesh.clone()));
            let mirrored = object.transform.mirrors();
            for expected in place["sides"].as_array().unwrap() {
                let point = |key: &str| {
                    let place: [f64; 3] = serde_json::from_value(expected[key].clone()).unwrap();
                    DVec3::from(place)
                };
                let (normal, middle) = (point("normal"), point("centroidMm"));
                // Somebody clicks on a triangle of that side.
                let triangle = (0..mesh.triangles().len() as u32)
                    .map(|triangle| surface.corners(triangle, &object.transform))
                    .find(|triangle| {
                        let (out, at) = facing(*triangle);
                        let out = if mirrored { -out } else { out };
                        out.dot(normal) > 0.999 && (at - middle).dot(normal).abs() < 1e-3
                    })
                    .unwrap();
                let Exact { bounds, side } = library.look(&object, triangle).unwrap();
                let recorded: [[f64; 3]; 2] =
                    serde_json::from_value(place["bounds"].clone()).unwrap();
                for (got, want) in [bounds.min, bounds.max].iter().zip(&recorded) {
                    for (got, want) in got.iter().zip(want) {
                        close(*got, *want, 1e-9);
                    }
                }
                let Some(Side {
                    area,
                    form:
                        Form::Flat {
                            facing,
                            middle: found,
                            openings,
                        },
                }) = side
                else {
                    panic!("{side:?}");
                };
                close(area, expected["areaMm2"].as_f64().unwrap(), 1e-9);
                close(DVec3::from(facing).dot(normal), 1.0, 1e-12);
                assert!(
                    DVec3::from(found).distance(middle) < 1e-7,
                    "{}",
                    measured.model
                );
                assert_eq!(
                    openings,
                    Some(expected["innerLoops"].as_u64().unwrap() as usize)
                );
                count += 1;
            }
        }
    }
    assert_eq!(count, 4 * (11 + 2 + 6));
}

fn plate() -> Recipe {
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

/// Parts made from dimensions are exact too, whichever triangles stand in for them.
#[test]
fn holes_and_roundings_have_the_sizes_they_were_made_with() {
    let library = Library::new();
    let recipe = plate();
    let mirror = [
        [0.0, -2.0, 0.0, 90.0],
        [-2.0, 0.0, 0.0, 80.0],
        [0.0, 0.0, 2.0, 10.0],
    ];
    let mirror = Transform::new(mirror).unwrap();
    for (place, scale) in [(Transform::IDENTITY, 1.0), (mirror, 2.0)] {
        let mesh = build(&recipe).unwrap();
        let mut object = part(&mesh, place);
        object.recipe = Some(recipe.clone());
        let surface = Surface::new(Arc::new(mesh));
        let to = |point: [f64; 3]| DVec3::from(place.apply(point));
        // One triangle of each: a hole, a rounded edge, and the top.
        let mut kinds = [None; 3];
        for triangle in 0..surface.mesh().triangles().len() as u32 {
            let found = side(&surface, triangle, &place).unwrap();
            let kind = match found.side.form {
                Form::Round { hollow: true, .. } => 0,
                Form::Round { .. } => 1,
                Form::Flat { facing, .. } if facing[2] > 0.9 => 2,
                _ => continue,
            };
            kinds[kind] = kinds[kind].or(Some((triangle, found.side)));
        }
        for (kind, found) in kinds.into_iter().enumerate() {
            let (triangle, rough) = found.unwrap();
            let exact = library.look(&object, surface.corners(triangle, &place));
            let exact = exact.unwrap().side.unwrap();
            let size = scale * scale;
            match exact.form {
                Form::Round {
                    axis,
                    middle,
                    radius,
                    hollow,
                    ..
                } => {
                    let (wide, around) = [(2.6, 2.0 * PI), (4.0, PI / 2.0)][kind];
                    close(radius, wide * scale, 1e-12);
                    close(exact.area, around * wide * 10.0 * size, 1e-9);
                    close(axis[2].abs(), 1.0, 1e-12);
                    assert_eq!(hollow, kind == 0);
                    let places: &[[f64; 3]] = if hollow {
                        &[[12.0, 14.0, 5.0], [28.0, 14.0, 5.0]]
                    } else {
                        &[
                            [4.0, 4.0, 5.0],
                            [36.0, 4.0, 5.0],
                            [4.0, 26.0, 5.0],
                            [36.0, 26.0, 5.0],
                        ]
                    };
                    let near = |place: &[f64; 3]| to(*place).distance(middle.into()) < 1e-7;
                    assert!(places.iter().any(near), "{middle:?}");
                }
                Form::Flat {
                    facing, openings, ..
                } => {
                    let area = 1200.0 - (4.0 - PI) * 16.0 - 2.0 * PI * 2.6 * 2.6;
                    close(exact.area, area * size, 1e-9);
                    close(facing[2], 1.0, 1e-12);
                    assert_eq!((kind, openings), (2, Some(2)));
                }
                Form::Other => panic!("{kind}"),
            }
            // What the triangles say is close to that.
            close(rough.area, exact.area, 0.01);
        }
    }

    // A fit test is two solids. Its peg and its hole are what it's for.
    let recipe = Recipe::new(Base::FitTest {
        peg: 6.0,
        clearance: 0.2,
    });
    let mesh = build(&recipe).unwrap();
    let mut object = part(&mesh, Transform::IDENTITY);
    object.recipe = Some(recipe);
    let surface = Surface::new(Arc::new(mesh));
    let mut widths = Vec::new();
    for triangle in (0..surface.mesh().triangles().len() as u32).step_by(7) {
        let found = side(&surface, triangle, &Transform::IDENTITY).map(|found| found.side.form);
        let Some(Form::Round { radius: rough, .. }) = found else {
            continue;
        };
        if widths
            .iter()
            .any(|known: &f64| (known - rough).abs() < 0.01)
        {
            continue;
        }
        let exact = library.look(&object, surface.corners(triangle, &Transform::IDENTITY));
        let exact = exact.unwrap();
        close(exact.bounds.max[0], object.bounds.max[0], 1e-3);
        let Form::Round { radius, .. } = exact.side.unwrap().form else {
            panic!("{exact:?}");
        };
        close(rough, radius, 1e-3);
        widths.push(radius);
    }
    widths.sort_by(f64::total_cmp);
    assert_eq!(widths.len(), 3, "{widths:?}");
    for (got, want) in widths.iter().zip([3.0, 3.1, 8.0]) {
        close(*got, want, 1e-12);
    }
}

/// All corners of the triangles that fill a round end are on its rim, and so are the ones of the
/// wall. A click still finds the right one.
#[test]
fn every_triangle_belongs_to_the_side_it_was_made_from() {
    for (diameter, height) in [(20.0, 30.0), (20.0, 0.02), (0.5, 200.0)] {
        let recipe = Recipe::new(Base::Cylinder { diameter, height });
        let solid = build_exact(&recipe).unwrap().remove(0);
        let mesh = mesh_of(&solid).unwrap();
        let surface = Surface::new(Arc::new(mesh));
        for triangle in 0..surface.mesh().triangles().len() as u32 {
            let corners = surface.corners(triangle, &Transform::IDENTITY);
            let end = facing(corners).0.z.abs() > 0.5;
            let found = solid.side_of(corners).unwrap();
            let flat = matches!(found.form, studio_cad::SideForm::Flat { .. });
            assert_eq!(end, flat, "{diameter} {height} {corners:?}");
        }
    }
    let solid = build_exact(&plate()).unwrap().remove(0);
    let beside = [[90.0, 0.0, 0.0], [91.0, 0.0, 0.0], [90.0, 1.0, 0.0]];
    assert_eq!(solid.side_of(beside), None);
    let point = [[1.0, 1.0, 10.0]; 3];
    assert_eq!(solid.side_of(point), None);
}

/// The triangles of a part that was made from dimensions have flat sides where it's round. Where a
/// hole cuts those off, their corners aren't on the real surface.
#[test]
fn every_place_on_a_part_with_a_hole_across_it_is_exact() {
    let base = Base::Cylinder {
        diameter: 20.0,
        height: 30.0,
    };
    let middle = build(&Recipe::new(base)).unwrap().bounds();
    let middle = [0, 1, 2].map(|axis| f64::midpoint(middle.min[axis], middle.max[axis]));
    let recipe = Recipe {
        base,
        edges: None,
        holes: vec![Holes {
            start: [middle[0] - 20.0, middle[1], middle[2]],
            direction: [1.0, 0.0, 0.0],
            diameter: 6.0,
            depth: 40.0,
            count: 1,
            step: [0.0; 3],
        }],
    };
    let solid = build_exact(&recipe).unwrap().remove(0);
    let surface = Surface::new(Arc::new(build(&recipe).unwrap()));
    let mut kinds = [0; 3];
    for triangle in 0..surface.mesh().triangles().len() as u32 {
        let corners = surface.corners(triangle, &Transform::IDENTITY);
        let (out, at) = facing(corners);
        let found = solid.side_of(corners);
        let found = found.unwrap_or_else(|| panic!("nothing exact at {at}"));
        match found.form {
            studio_cad::SideForm::Flat { .. } => {
                assert!(out.z.abs() > 0.999, "{at} isn't on an end");
                close(found.area, PI * 100.0, 1e-9);
                assert_eq!(found.openings, 0);
                kinds[0] += 1;
            }
            studio_cad::SideForm::Round {
                radius,
                length,
                whole,
                hollow,
                ..
            } => {
                let away = (at.x - middle[0]).hypot(at.y - middle[1]);
                assert_eq!(hollow, away < 9.9, "{at}");
                close(radius, if hollow { 3.0 } else { 10.0 }, 1e-12);
                close(length, if hollow { 20.0 } else { 30.0 }, 1e-6);
                assert!(whole);
                kinds[1 + usize::from(hollow)] += 1;
            }
            studio_cad::SideForm::Other => panic!("{at}"),
        }
        // The triangles say about the same.
        let rough = side(&surface, triangle, &Transform::IDENTITY).map(|found| found.side.form);
        match rough {
            Some(Form::Round { radius, hollow, .. }) => {
                close(radius, if hollow { 3.0 } else { 10.0 }, 1e-3);
            }
            Some(Form::Flat { .. }) => assert!(out.z.abs() > 0.999, "{at} isn't flat"),
            other => assert_eq!(other, None),
        }
    }
    assert!(kinds.iter().all(|kind| *kind > 60), "{kinds:?}");
}

/// Numbers that look random, but are the same every time.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: u64) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % limit) as f64
    }

    /// A block or a rod, with a few of each added or taken away, and maybe rounded corners.
    fn solid(&mut self) -> Option<Solid> {
        let base = [
            30.0 + self.below(20),
            30.0 + self.below(20),
            8.0 + self.below(20),
        ];
        let mut solid = if self.below(3) == 0.0 {
            Solid::cylinder([20.0, 20.0, 0.0], [0.0, 0.0, base[2]], base[0] / 2.0).ok()?
        } else {
            let block = Solid::cuboid(base).ok()?;
            let round = 2.0 + self.below(6);
            if self.below(2) == 0.0 {
                block.fillet_upright_edges(round).ok()?
            } else {
                block
            }
        };
        for _ in 0..1 + self.below(4) as usize {
            let axis = self.below(3) as usize;
            let mut start = [0, 1, 2].map(|i| self.below(base[i] as u64 + 1));
            start[axis] -= self.below(20);
            let mut along = [0.0; 3];
            along[axis] = 15.0 + self.below(60);
            let tool = match self.below(6) as u32 {
                0..4 => Solid::cylinder(start, along, 1.5 + self.below(28) / 2.0),
                4 => Solid::sphere(3.0 + self.below(8)).and_then(|ball| {
                    let [x, y, z] = start;
                    ball.placed(&[[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]])
                }),
                _ => {
                    let size = [0, 1, 2].map(|_| 3.0 + self.below(15));
                    Solid::cuboid(size).and_then(|block| {
                        let [x, y, z] = start;
                        block.placed(&[[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]])
                    })
                }
            };
            let tool = tool.ok()?;
            solid = if self.below(3) == 0.0 {
                let mut joined = Solid::join(&[solid, tool]).ok()?;
                if joined.len() > 1 {
                    return None;
                }
                joined.remove(0)
            } else {
                solid.cut(&tool).ok()?
            };
        }
        Some(solid)
    }
}

/// The CAD shape knows what each triangle is a part of. So what the triangles alone say can be
/// checked: they may know less, but nothing else.
#[test]
fn triangles_never_say_something_that_isnt_so() {
    let mut numbers = Numbers(number_from("STUDIO_SEED", 61));
    let (mut round, mut flat, mut unknown) = (0, 0, [0; 3]);
    let mut wrong: Vec<String> = Vec::new();
    for shape in 0..number_from("STUDIO_SHAPES", 60) {
        let Some(solid) = numbers.solid() else {
            continue;
        };
        let Ok(mesh) = mesh_of(&solid) else { continue };
        let surface = Surface::new(Arc::new(mesh));
        let count = surface.mesh().triangles().len() as u32;
        for triangle in (numbers.below(7) as u32..count).step_by((count / 25).max(1) as usize) {
            let corners = surface.corners(triangle, &Transform::IDENTITY);
            let Some(exact) = solid.side_of(corners).filter(|_| !is_sliver(corners)) else {
                continue;
            };
            let rough = side(&surface, triangle, &Transform::IDENTITY).map(|found| found.side);
            let at = facing(corners).1;
            let what =
                format!("shape {shape}, triangle {triangle} at {at:.3}: {rough:?} is {exact:?}");
            let near = |area: f64| (area - exact.area).abs() < 0.03 * exact.area + 0.5;
            match (rough, exact.form) {
                (None, form) => {
                    let kind = match form {
                        studio_cad::SideForm::Round { .. } => 0,
                        studio_cad::SideForm::Flat { .. } => 1,
                        studio_cad::SideForm::Other => 2,
                    };
                    unknown[kind] += 1;
                }
                (
                    Some(Side {
                        form:
                            Form::Round {
                                radius,
                                whole,
                                hollow,
                                ..
                            },
                        area,
                    }),
                    studio_cad::SideForm::Round {
                        radius: real,
                        whole: all,
                        hollow: hole,
                        ..
                    },
                ) => {
                    // A sliver that nearly closes it can be too thin to be sure about. Then it isn't
                    // called whole.
                    let same = (radius - real).abs() < 0.02 && hollow == hole && (all || !whole);
                    // Where something cuts a hole in two, the pieces can still touch.
                    let pieces = || near(area + exact.area - all_of(&solid, &surface, &exact));
                    if !same || !near(area) && !pieces() {
                        wrong.push(what);
                    }
                    round += 1;
                }
                (
                    Some(Side {
                        form: Form::Flat { facing, .. },
                        area,
                    }),
                    studio_cad::SideForm::Flat { facing: real },
                ) => {
                    let same = DVec3::from(facing).dot(DVec3::from(real));
                    if same <= 0.9999 || !near(area) {
                        wrong.push(what);
                    }
                    flat += 1;
                }
                _ => wrong.push(what),
            }
        }
    }
    println!("{round} round, {flat} flat, {unknown:?} unknown");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let silent = unknown[0] + unknown[1];
    assert!(
        round > 200 && flat > 300 && silent * 10 < round + flat,
        "{round} {flat} {unknown:?}"
    );
}

/// The area of everything that's on the same cylinder as a round side.
fn all_of(solid: &Solid, surface: &Surface, side: &studio_cad::Side) -> f64 {
    let cylinder = |side: &studio_cad::Side| match side.form {
        studio_cad::SideForm::Round {
            axis, on, radius, ..
        } => Some((DVec3::from(axis), DVec3::from(on), radius)),
        _ => None,
    };
    let (axis, on, radius) = cylinder(side).unwrap();
    let mut areas: Vec<f64> = Vec::new();
    for triangle in 0..surface.mesh().triangles().len() as u32 {
        let found = solid.side_of(surface.corners(triangle, &Transform::IDENTITY));
        let Some((found, (_, there, other))) =
            found.and_then(|side| Some((side, cylinder(&side)?)))
        else {
            continue;
        };
        let away = (there - on).reject_from_normalized(axis).length();
        let known = areas.iter().any(|area| (area - found.area).abs() < 1e-6);
        if away < 1e-6 && (other - radius).abs() < 1e-6 && !known {
            areas.push(found.area);
        }
    }
    areas.iter().sum()
}

/// Whether a triangle is so narrow that nobody could click on it. Such a piece of a flat side can
/// be on the circle of the rounded edge next to it.
fn is_sliver(corners: [[f64; 3]; 3]) -> bool {
    let [a, b, c] = corners.map(DVec3::from);
    let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
    (b - a).cross(c - a).length() < 0.1 * longest
}

/// To look further than usual, set `STUDIO_SEED` and `STUDIO_SHAPES` to other numbers.
fn number_from(name: &str, usual: u64) -> u64 {
    let set = std::env::var(name).ok();
    set.and_then(|set| set.parse().ok()).unwrap_or(usual)
}

#[test]
fn what_has_no_exact_numbers_says_why() {
    let library = Library::new();
    let recipe = plate();
    let mesh = build(&recipe).unwrap();
    let click = [[10.0, 5.0, 10.0], [12.0, 5.0, 10.0], [10.0, 7.0, 10.0]];
    let plain = part(&mesh, Transform::IDENTITY);
    assert!(!is_exact(&plain));
    assert_eq!(
        library.look(&plain, click).unwrap_err(),
        "This part has no exact shape."
    );

    let stretch = DMat3::from_diagonal(DVec3::new(1.0, 1.0, 1.5)).to_cols_array_2d();
    let rows = [0, 1, 2].map(|row| [stretch[0][row], stretch[1][row], stretch[2][row], 0.0]);
    let mut stretched = part(&mesh, Transform::new(rows).unwrap());
    stretched.recipe = Some(recipe.clone());
    let refused = library.look(&stretched, click).unwrap_err();
    assert_eq!(
        refused,
        "It's stretched, so nothing exact is known about it."
    );

    let mut damaged = part(&mesh, Transform::IDENTITY);
    let mut bytes = build_exact(&recipe).unwrap()[0].to_brep().unwrap();
    bytes.truncate(bytes.len() / 2);
    damaged.solid = Some(library.add(&bytes));
    assert!(library.look(&damaged, click).is_err());

    // Somewhere that's not on it: its size is known, but there's no side.
    let mut part = part(&mesh, Transform::IDENTITY);
    part.recipe = Some(recipe);
    let away = click.map(|[x, y, z]| [x, y, z + 5.0]);
    let found = library.look(&part, away).unwrap();
    assert_eq!((found.side, found.bounds.max), (None, [40.0, 30.0, 10.0]));
}
