//! GLB files, for viewers and websites. They show parts as Studio does, with colours and pictures.

use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use studio_mesh::{Colour, Mesh, Sampler};
use studio_scene::{Filament, Object, Scene};

/// What a part without a colour looks like here.
const PLAIN: Colour = [0xC9, 0xCD, 0xD6, 0xFF];
const NUMBERS: u32 = 5126;
const CORNERS: u32 = 34962;

/// A part with everything that shows on it.
pub struct Shown<'a, F> {
    pub object: &'a Object<F>,
    pub mesh: Arc<Mesh>,
    pub picture: Option<Picture>,
}

pub struct Picture {
    pub png: Arc<Vec<u8>>,
    /// Where each corner of each triangle sits on it: six 32-bit numbers a triangle.
    pub places: Vec<u8>,
    pub sampler: Sampler,
}

/// Three corners with a colour each.
type Colours = [[f32; 3]; 3];

#[derive(Default)]
struct Glb {
    data: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    materials: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    images: Vec<Value>,
    samplers: Vec<Value>,
    textures: Vec<Value>,
    /// Pictures that are in it already, and their numbers. Parts can share one.
    pictures: Vec<(Arc<Vec<u8>>, usize)>,
}

pub fn write<F>(scene: &Scene<F>, parts: &[Shown<'_, F>]) -> Vec<u8> {
    let mut glb = Glb::default();
    for part in parts {
        glb.add(&scene.filaments, part);
    }
    glb.finish()
}

/// Screens mix light, files store what it looks like.
fn light([red, green, blue, _]: Colour) -> [f32; 3] {
    [red, green, blue].map(|value| {
        let value = f64::from(value) / 255.0;
        let light = if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        };
        light as f32
    })
}

/// From millimetres with Z up to metres with Y up.
fn turned([x, y, z]: [f64; 3]) -> [f64; 3] {
    [x * 0.001, z * 0.001, y * -0.001]
}

impl Glb {
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        let mut view = json!({
            "buffer": 0, "byteOffset": self.data.len(), "byteLength": bytes.len(),
        });
        if let Some(target) = target {
            view["target"] = json!(target);
        }
        self.data.extend(bytes);
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        self.views.push(view);
        self.views.len() - 1
    }

    fn rows<const N: usize>(&mut self, rows: &[[f32; N]]) -> usize {
        let bytes: Vec<u8> = rows
            .as_flattened()
            .iter()
            .flat_map(|n| n.to_le_bytes())
            .collect();
        let view = self.view(&bytes, Some(CORNERS));
        self.accessors.push(json!({
            "bufferView": view, "componentType": NUMBERS, "count": rows.len(), "type": format!("VEC{N}"),
        }));
        self.accessors.len() - 1
    }

    fn add<F>(&mut self, filaments: &[Filament], part: &Shown<'_, F>) {
        let object = part.object;
        let filament = |id: u32| {
            let found = filaments.iter().find(|filament| filament.id == id);
            found.map_or(PLAIN, |filament| filament.colour)
        };
        let base = object
            .filament
            .map(filament)
            .or(object.colour)
            .unwrap_or(PLAIN);
        let mut paint: BTreeMap<u32, Colours> = object
            .corner_colours
            .iter()
            .map(|(face, colours)| (*face, colours.map(light)))
            .collect();
        for (face, id) in &object.face_filaments {
            paint.insert(*face, [light(filament(*id)); 3]);
        }
        // The same rule as in the view: a filament wins over the picture, and so does paint.
        let picture = part.picture.as_ref().filter(|_| object.filament.is_none());
        let all = 0..part.mesh.triangles().len() as u32;
        let (pictured, plain): (Vec<u32>, Vec<u32>) =
            all.partition(|face| picture.is_some() && !paint.contains_key(face));

        let mut pieces = Vec::new();
        if let Some(picture) = picture.filter(|_| !pictured.is_empty()) {
            let texture = self.texture(picture);
            let material = self.material([1.0; 3], Some(texture));
            let places = picture.places.as_chunks::<4>().0;
            let places: Vec<f32> = places.iter().map(|n| f32::from_le_bytes(*n)).collect();
            let places = places.as_chunks::<2>().0;
            let corner = |face: u32, corner: usize| places[face as usize * 3 + corner];
            let rows = self.corners(part, &pictured, corner);
            let places = self.rows(&rows);
            pieces.push(self.piece(part, &pictured, material, &[("TEXCOORD_0", places)]));
        }
        if !plain.is_empty() {
            let painted = plain.iter().any(|face| paint.contains_key(face));
            if painted {
                let base = [light(base); 3];
                let colour = |face: u32, corner: usize| paint.get(&face).unwrap_or(&base)[corner];
                let rows = self.corners(part, &plain, colour);
                let colours = self.rows(&rows);
                let material = self.material([1.0; 3], None);
                pieces.push(self.piece(part, &plain, material, &[("COLOR_0", colours)]));
            } else {
                let material = self.material(light(base), None);
                pieces.push(self.piece(part, &plain, material, &[]));
            }
        }
        self.meshes
            .push(json!({ "name": object.name, "primitives": pieces }));
        self.nodes
            .push(json!({ "name": object.name, "mesh": self.meshes.len() - 1 }));
    }

    /// Something for each corner of these triangles, in the order they're written.
    fn corners<F, T>(
        &self,
        part: &Shown<'_, F>,
        faces: &[u32],
        value: impl Fn(u32, usize) -> T,
    ) -> Vec<T> {
        // Mirrored triangles would face the wrong way.
        let order = if part.object.transform.mirrors() {
            [0, 2, 1]
        } else {
            [0, 1, 2]
        };
        let each = faces
            .iter()
            .flat_map(|face| order.map(|corner| (*face, corner)));
        each.map(|(face, corner)| value(face, corner)).collect()
    }

    fn piece<F>(
        &mut self,
        part: &Shown<'_, F>,
        faces: &[u32],
        material: usize,
        more: &[(&str, usize)],
    ) -> Value {
        let (vertices, triangles) = (part.mesh.vertices(), part.mesh.triangles());
        let place = &part.object.transform;
        let corner = |face: u32, corner: usize| {
            let vertex = vertices[triangles[face as usize][corner] as usize];
            turned(place.apply(vertex.map(f64::from))).map(|value| value as f32)
        };
        let points = self.corners(part, faces, corner);
        let normals: Vec<_> = points.as_chunks::<3>().0.iter().flat_map(facing).collect();
        let position = self.rows(&points);
        let bound = |pick: fn(f32, f32) -> f32| -> [f32; 3] {
            let all = points.iter().copied();
            let found = all.reduce(|a, b| std::array::from_fn(|axis| pick(a[axis], b[axis])));
            found.unwrap_or_default()
        };
        self.accessors[position]["min"] = json!(bound(f32::min));
        self.accessors[position]["max"] = json!(bound(f32::max));
        let mut attributes = json!({ "POSITION": position, "NORMAL": self.rows(&normals) });
        for (name, rows) in more {
            attributes[*name] = json!(rows);
        }
        json!({ "attributes": attributes, "material": material, "mode": 4 })
    }

    fn material(&mut self, [red, green, blue]: [f32; 3], texture: Option<usize>) -> usize {
        let mut look = json!({
            "baseColorFactor": [red, green, blue, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.8,
        });
        if let Some(texture) = texture {
            look["baseColorTexture"] = json!({ "index": texture });
        }
        // Meshes with holes have an inside that can be seen.
        self.materials
            .push(json!({ "pbrMetallicRoughness": look, "doubleSided": true }));
        self.materials.len() - 1
    }

    fn texture(&mut self, picture: &Picture) -> usize {
        let same = |(png, _): &(Arc<Vec<u8>>, usize)| Arc::ptr_eq(png, &picture.png);
        let known = self.pictures.iter().find(|known| same(known));
        let source = known.map(|(_, image)| *image).unwrap_or_else(|| {
            let view = self.view(&picture.png, None);
            let image = json!({ "bufferView": view, "mimeType": "image/png" });
            self.images.push(image);
            let source = self.images.len() - 1;
            self.pictures.push((picture.png.clone(), source));
            source
        });
        let settings = [
            ("magFilter", picture.sampler.magnify),
            ("minFilter", picture.sampler.minify),
            ("wrapS", picture.sampler.wrap_s),
            ("wrapT", picture.sampler.wrap_t),
        ];
        let settings = settings
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?)));
        let sampler: serde_json::Map<_, _> = settings
            .map(|(name, value)| (name.to_owned(), json!(value)))
            .collect();
        let sampler = put(&mut self.samplers, sampler.into());
        put(
            &mut self.textures,
            json!({ "source": source, "sampler": sampler }),
        )
    }

    fn finish(self) -> Vec<u8> {
        let mut document = json!({
            "asset": { "version": "2.0", "generator": "Vocs 3D Studio" },
            "scene": 0,
            "scenes": [{ "nodes": (0..self.nodes.len()).collect::<Vec<_>>() }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "materials": self.materials,
            "accessors": self.accessors,
            "bufferViews": self.views,
            "buffers": [{ "byteLength": self.data.len() }],
        });
        // Empty lists aren't allowed.
        for (name, list) in [
            ("images", self.images),
            ("samplers", self.samplers),
            ("textures", self.textures),
        ] {
            if !list.is_empty() {
                document[name] = list.into();
            }
        }
        let mut text = document.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut file = Vec::with_capacity(28 + text.len() + self.data.len());
        file.extend(b"glTF");
        file.extend(2u32.to_le_bytes());
        file.extend((28 + text.len() as u32 + self.data.len() as u32).to_le_bytes());
        for (kind, bytes) in [(b"JSON", &text), (b"BIN\0", &self.data)] {
            file.extend((bytes.len() as u32).to_le_bytes());
            file.extend(kind);
            file.extend(bytes);
        }
        file
    }
}

/// The number of an item in a list. Adds it if there's none like it.
fn put(list: &mut Vec<Value>, item: Value) -> usize {
    let known = list.iter().position(|other| *other == item);
    known.unwrap_or_else(|| {
        list.push(item);
        list.len() - 1
    })
}

/// Which way a triangle faces, for each of its corners.
fn facing([a, b, c]: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let minus = |a: &[f32; 3], b: &[f32; 3]| -> [f64; 3] {
        std::array::from_fn(|axis| f64::from(a[axis]) - f64::from(b[axis]))
    };
    let (u, v) = (minus(b, a), minus(c, a));
    let across = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = across.iter().map(|part| part * part).sum::<f64>().sqrt();
    // A triangle without area doesn't face anywhere, but the file has to say something.
    let facing = if length > 0.0 {
        across.map(|part| (part / length) as f32)
    } else {
        [0.0, 1.0, 0.0]
    };
    [facing; 3]
}
