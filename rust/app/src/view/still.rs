//! Small pictures of what's on a plate, for the library. They're drawn without the graphics card, so
//! that can happen in the background, and on any computer. They look like the 3D view.

use super::{Item, Skin, camera::Camera, pick::as_matrix};
use glam::{DVec3, DVec4, Vec2, Vec3};
use std::cell::OnceCell;
use studio_mesh::Bounds;

/// Every pixel is the average of this many, squared, so that edges are smooth.
const FINER: usize = 2;

/// Four bytes a pixel. Where nothing is, the last one is 0.
pub struct Still {
    pub size: [usize; 2],
    pub bytes: Vec<u8>,
}

/// Something that's being drawn, before it's made smooth.
struct Canvas {
    size: [usize; 2],
    /// 1 at the front, and 0 far away.
    depths: Vec<f32>,
    colours: Vec<[u8; 4]>,
}

/// A corner of a triangle: where it is on the canvas, how near, and what a picture there is divided
/// by to look right from the side.
#[derive(Clone, Copy)]
struct Corner {
    at: Vec2,
    depth: f32,
    over: f32,
}

/// `None` if there's nothing to see.
pub fn draw_still(items: &[Item], size: [usize; 2]) -> Option<Still> {
    let bounds = items.iter().map(|item| item.bounds).reduce(|all, one| {
        let pick = |how: fn(f64, f64) -> f64, a: [f64; 3], b: [f64; 3]| {
            std::array::from_fn(|axis| how(a[axis], b[axis]))
        };
        Bounds {
            min: pick(f64::min, all.min, one.min),
            max: pick(f64::max, all.max, one.max),
        }
    })?;
    let finer = size.map(|side| side * FINER);
    let mut canvas = Canvas {
        size: finer,
        depths: vec![0.0; finer[0] * finer[1]],
        colours: vec![[0; 4]; finer[0] * finer[1]],
    };
    let aspect = size[0] as f64 / size[1] as f64;
    let camera = Camera::around(&bounds, aspect);
    let (screen, eye) = (camera.matrix(aspect), camera.eye());
    for item in items {
        canvas.draw(item, &screen, eye);
    }
    Some(canvas.smooth())
}

impl Canvas {
    fn draw(&mut self, item: &Item, screen: &glam::DMat4, eye: DVec3) {
        let world = as_matrix(&item.transform);
        let [wide, high] = self.size.map(|side| side as f64);
        let places = item.mesh.vertices().iter();
        let places = places.map(|place| world.transform_point3(place.map(f64::from).into()));
        let places: Vec<DVec3> = places.collect();
        let corners = places.iter().map(|place| {
            let DVec4 { x, y, z, w } = screen * place.extend(1.0);
            // The camera is outside of everything, so nothing is behind it.
            let over = 1.0 / w.max(1e-9);
            let at = DVec3::new(
                (x * over + 1.0) / 2.0 * wide,
                (1.0 - y * over) / 2.0 * high,
                0.0,
            );
            Corner {
                at: at.truncate().as_vec2(),
                depth: (z * over) as f32,
                over: over as f32,
            }
        });
        let corners: Vec<Corner> = corners.collect();
        let mut painted = item.colours.corners.iter().peekable();
        for (number, triangle) in item.mesh.triangles().iter().enumerate() {
            let paint = painted.next_if(|(face, _)| **face as usize == number);
            let [a, b, c] = triangle.map(|corner| places[corner as usize]);
            let facing = (b - a).cross(c - a);
            if facing.length_squared() == 0.0 {
                continue;
            }
            let light = light(eye - a, facing.normalize());
            let shape = triangle.map(|corner| corners[corner as usize]);
            let skin = item.skin.as_ref();
            let skin = skin.filter(|_| item.colours.pictured && paint.is_none());
            if let Some(skin) = skin {
                let places = places_of(skin, number);
                self.fill(shape, |weights| {
                    shade(sample(skin, mix(places, weights)), light)
                });
                continue;
            }
            match paint {
                Some((_, colours)) if colours[0] != colours[1] || colours[0] != colours[2] => {
                    let colours = colours.map(|colour| Vec3::from(colour.map(f32::from)));
                    self.fill(shape, |weights| {
                        let [a, b, c] = colours;
                        let colour = a * weights.x + b * weights.y + c * weights.z;
                        shade(colour.to_array().map(|part| part.round() as u8), light)
                    });
                }
                _ => {
                    let colour = paint.map_or(item.colours.base, |(_, colours)| colours[0]);
                    // Most triangles of a large model are too small to be seen.
                    let shaded = OnceCell::new();
                    self.fill(shape, |_| *shaded.get_or_init(|| shade(colour, light)));
                }
            }
        }
    }

    /// Fills a triangle where nothing is nearer. `colour` gets how much each corner counts.
    fn fill(&mut self, corners: [Corner; 3], colour: impl Fn(Vec3) -> [u8; 3]) {
        let [wide, high] = self.size;
        let [a, b, c] = corners.map(|corner| corner.at);
        let area = (b - a).perp_dot(c - a);
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let (low, far) = (a.min(b).min(c), a.max(b).max(c));
        // The middle of a pixel decides whether it's inside.
        let from = |place: f32| (place - 0.5).ceil().max(0.0) as usize;
        let to = |place: f32, most: usize| ((place - 0.5).floor() + 1.0).clamp(0.0, most as f32);
        for y in from(low.y)..to(far.y, high) as usize {
            for x in from(low.x)..to(far.x, wide) as usize {
                let at = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let weights = Vec3::new(
                    (b - at).perp_dot(c - at),
                    (c - at).perp_dot(a - at),
                    (a - at).perp_dot(b - at),
                ) / area;
                if weights.min_element() < 0.0 {
                    continue;
                }
                let depth = weights.dot(Vec3::from(corners.map(|corner| corner.depth)));
                let place = y * wide + x;
                if depth <= self.depths[place] {
                    continue;
                }
                self.depths[place] = depth;
                let over = weights * Vec3::from(corners.map(|corner| corner.over));
                let [red, green, blue] = colour(over / over.element_sum());
                self.colours[place] = [red, green, blue, 255];
            }
        }
    }

    fn smooth(self) -> Still {
        let [wide, high] = self.size.map(|side| side / FINER);
        let mut bytes = Vec::with_capacity(wide * high * 4);
        for (y, x) in (0..high).flat_map(|y| (0..wide).map(move |x| (y, x))) {
            let mut sum = [0u32; 4];
            for (down, across) in (0..FINER).flat_map(|down| (0..FINER).map(move |a| (down, a))) {
                let place = (y * FINER + down) * self.size[0] + x * FINER + across;
                let pixel = self.colours[place];
                if pixel[3] > 0 {
                    for (sum, part) in sum.iter_mut().zip(pixel) {
                        *sum += u32::from(part);
                    }
                }
            }
            let seen = sum[3] / 255;
            // Where nothing is doesn't make the edges dark.
            let part = |part: u32| part.checked_div(seen).unwrap_or(0) as u8;
            let around = (FINER * FINER) as u32;
            bytes.extend([
                part(sum[0]),
                part(sum[1]),
                part(sum[2]),
                (sum[3] / around) as u8,
            ]);
        }
        Still {
            size: [wide, high],
            bytes,
        }
    }
}

fn mix(places: [Vec2; 3], weights: Vec3) -> Vec2 {
    let [a, b, c] = places;
    a * weights.x + b * weights.y + c * weights.z
}

/// Where the corners of a triangle are on its picture.
fn places_of(skin: &Skin, triangle: usize) -> [Vec2; 3] {
    let numbers = skin.places.as_chunks::<4>().0;
    let number = |at: usize| {
        numbers
            .get(triangle * 6 + at)
            .map_or(0.0, |n| f32::from_le_bytes(*n))
    };
    [0, 2, 4].map(|at| Vec2::new(number(at), number(at + 1)))
}

fn sample(skin: &Skin, at: Vec2) -> [u8; 3] {
    let image = &skin.image;
    let pixel = |place: f32, side: u32, wrap: Option<u32>| {
        // These are glTF's numbers.
        let place = match wrap {
            Some(33071) => place.clamp(0.0, 1.0),
            Some(33648) => 1.0 - (place.rem_euclid(2.0) - 1.0).abs(),
            _ => place.rem_euclid(1.0),
        };
        ((place * side as f32) as usize).min(side as usize - 1)
    };
    let x = pixel(at.x, image.width, skin.sampler.wrap_s);
    let y = pixel(at.y, image.height, skin.sampler.wrap_t);
    let pixels = image.rgb.as_chunks::<3>().0;
    let found = pixels.get(y * image.width as usize + x);
    found.copied().unwrap_or([128; 3])
}

// The same as in `light.wgsl`.

/// How much light a flat surface gets from the lamp and the sky, for each colour.
fn light(view: DVec3, mut normal: DVec3) -> Vec3 {
    if normal.dot(view) < 0.0 {
        normal = -normal;
    }
    let normal = normal.as_vec3();
    let (low, high) = (Vec3::new(0.20, 0.19, 0.20), Vec3::new(0.46, 0.50, 0.49));
    let sky = low.lerp(high, normal.z * 0.5 + 0.5);
    let lamp = Vec3::new(0.36, -0.59, 0.72).normalize();
    sky + Vec3::new(0.62, 0.62, 0.57) * normal.dot(lamp).max(0.0)
}

fn shade(colour: [u8; 3], light: Vec3) -> [u8; 3] {
    let to_light = |part: f32| {
        if part <= 0.04045 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    };
    let to_screen = |part: f32| {
        let part = part.clamp(0.0, 1.0);
        if part <= 0.003_130_8 {
            part * 12.92
        } else {
            1.055 * part.powf(1.0 / 2.4) - 0.055
        }
    };
    let light = light.to_array();
    std::array::from_fn(|part| {
        let colour = to_light(f32::from(colour[part]) / 255.0);
        (to_screen(colour * light[part]) * 255.0).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Colours, tests::item};
    use super::*;
    use std::{collections::BTreeMap, sync::Arc};
    use studio_mesh::{Image, Sampler};

    const RED: [u8; 3] = [230, 30, 30];
    const GREEN: [u8; 3] = [30, 200, 30];
    const SIZE: [usize; 2] = [120, 80];

    fn at(x: f64, y: f64) -> [[f64; 4]; 3] {
        [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, 0.0]]
    }

    fn pixel(still: &Still, x: usize, y: usize) -> [u8; 4] {
        still.bytes.as_chunks::<4>().0[y * still.size[0] + x]
    }

    fn is_mostly(pixel: [u8; 4], part: usize) -> bool {
        let others = [0, 1, 2].into_iter().filter(|other| *other != part);
        pixel[3] == 255
            && others
                .into_iter()
                .all(|other| pixel[part] > 2 * pixel[other])
    }

    #[test]
    fn a_part_is_in_the_middle_with_nothing_around_it() {
        assert!(draw_still(&[], SIZE).is_none());
        let cube = item(1, "cube-binary.stl", at(50.0, 80.0), RED);
        let still = draw_still(std::slice::from_ref(&cube), SIZE).unwrap();
        assert_eq!((still.size, still.bytes.len()), (SIZE, 120 * 80 * 4));
        assert!(is_mostly(pixel(&still, 60, 40), 0));
        for (x, y) in [(0, 0), (119, 0), (0, 79), (119, 79)] {
            assert_eq!(pixel(&still, x, y)[3], 0);
        }
        // The top is brighter than the sides, and edges are smooth.
        let colours: Vec<_> = still.bytes.as_chunks::<4>().0.iter().collect();
        let shades: std::collections::BTreeSet<_> = colours
            .iter()
            .filter(|c| c[3] == 255)
            .map(|c| c[0])
            .collect();
        assert!(shades.len() >= 3, "{shades:?}");
        assert!(colours.iter().any(|c| (1..255).contains(&c[3])));
    }

    #[test]
    fn what_is_nearer_hides_the_rest() {
        let cube = |id, colour| item(id, "cube-binary.stl", at(0.0, 0.0), colour);
        let bounds = cube(1, RED).bounds;
        let middle = DVec3::from(bounds.min).midpoint(bounds.max.into());
        let towards = (Camera::around(&bounds, 1.5).eye() - middle).normalize();
        let moved = |item: Item, by: f64| {
            let [x, y, z] = (towards * by).to_array();
            let rows = [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]];
            let transform = studio_mesh::Transform::new(rows).unwrap();
            let bounds = item.mesh.placed_bounds(&transform).unwrap();
            Item {
                transform,
                bounds,
                ..item
            }
        };
        for swapped in [false, true] {
            let mut items = vec![moved(cube(1, RED), 30.0), moved(cube(2, GREEN), -30.0)];
            if swapped {
                items.reverse();
            }
            let found = pixel(&draw_still(&items, SIZE).unwrap(), 60, 40);
            assert!(is_mostly(found, 0), "{swapped}: {found:?}");
        }
    }

    #[test]
    fn paint_and_pictures_show() {
        let mut cube = item(1, "cube-binary.stl", at(0.0, 0.0), RED);
        let faces = 0..cube.mesh.triangles().len() as u32;
        let corners: BTreeMap<_, _> = faces.map(|face| (face, [GREEN; 3])).collect();
        cube.colours = Colours {
            corners,
            ..cube.colours
        };
        let green = draw_still(std::slice::from_ref(&cube), SIZE).unwrap();
        assert!(is_mostly(pixel(&green, 60, 40), 1));

        // A picture that's blue on its left half and red on the right.
        let image = Image {
            width: 2,
            height: 1,
            rgb: vec![20, 20, 230, 230, 20, 20],
        };
        let sampler = Sampler {
            magnify: None,
            minify: None,
            wrap_s: None,
            wrap_t: None,
        };
        let skin = |u: f32| Skin {
            image: Arc::new(image.clone()),
            places: Arc::new([u, 0.5].map(f32::to_le_bytes).as_flattened().repeat(36)),
            sampler,
        };
        cube.colours.corners.clear();
        cube.colours.pictured = true;
        for (u, part) in [(0.25, 2), (0.75, 0), (1.25, 2), (-0.25, 0)] {
            cube.skin = Some(skin(u));
            let still = draw_still(std::slice::from_ref(&cube), SIZE).unwrap();
            assert!(is_mostly(pixel(&still, 60, 40), part), "{u}");
        }
    }

    #[test]
    #[ignore = "how fast it is only matters in a release build"]
    fn a_large_model_takes_a_moment() {
        let bytes = std::fs::read(std::env::var_os("STUDIO_LARGE_MODEL").unwrap()).unwrap();
        let mesh = studio_mesh::Mesh::from_stl(&bytes, studio_mesh::Unit::Millimetre).unwrap();
        let mut large = item(1, "cube-binary.stl", at(0.0, 0.0), RED);
        large.bounds = mesh.bounds();
        println!("{} triangles", mesh.triangles().len());
        large.mesh = Arc::new(mesh);
        let started = std::time::Instant::now();
        draw_still(&[large], [480, 240]).unwrap();
        println!("{:?}", started.elapsed());
    }
}
