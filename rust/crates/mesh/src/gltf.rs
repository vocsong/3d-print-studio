//! Reads the still, triangle-only part of glTF 2.0, as `.glb` or as `.gltf` with its data inside.
//!
//! It never opens another file or address. A file that needs something we don't support is
//! refused; one that merely offers it is read, and a finding says what was left out.

use crate::{
    Colour, CornerColours, Finding, Image, MAX_COORDINATE, MAX_MODEL_TRIANGLES, MAX_OBJECTS,
    MAX_PAINTED, MAX_TRIANGLES, Mesh, MeshError, Model, Object, Plate, Sampler, Source, Status,
    Texture, Transform, json, model::clean_name, transform::multiply,
};
use base64::{
    Engine as _,
    alphabet::STANDARD,
    engine::{GeneralPurpose, GeneralPurposeConfig},
};
use image::{
    DynamicImage, ImageDecoder as _,
    codecs::{jpeg::JpegDecoder, png::PngDecoder},
};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    sync::Arc,
};

/// Room for as many triangles as a whole project can have, each with corners of its own.
pub const MAX_GLTF_BYTES: usize = 512 * 1024 * 1024;
const MAX_JSON: usize = 4 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_IMAGE_SIDE: u32 = 2048;
const MAX_PIXELS: u32 = 16_777_216;
const MAX_VIEWS: usize = 4096;
/// Rows to check in all tables together. That's room for every corner of the largest project, with
/// its colour and its place on a picture. A file could also describe the same data over and over,
/// and keep us busy for hours.
const MAX_ROWS: usize = 100_000_000;

type Json = Map<String, Value>;
type Result<T> = std::result::Result<T, MeshError>;

fn bad(reason: &'static str) -> MeshError {
    MeshError::Gltf(reason)
}

fn need(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(bad(reason)) }
}

fn object<'a>(value: Option<&'a Value>, reason: &'static str) -> Result<&'a Json> {
    value.and_then(Value::as_object).ok_or(bad(reason))
}

/// A list that may be left out. Fails if it's something else, or too long.
fn list<'a>(parent: &'a Json, name: &str, limit: usize) -> Result<&'a [Value]> {
    match parent.get(name) {
        None => Ok(&[]),
        Some(Value::Array(items)) if items.len() <= limit => Ok(items),
        Some(_) => Err(bad("it has a list that is malformed or too long")),
    }
}

/// A whole number, written without a decimal point.
fn whole(value: Option<&Value>, min: usize, max: usize) -> Result<usize> {
    let number = value
        .and_then(Value::as_u64)
        .and_then(|number| usize::try_from(number).ok());
    number
        .filter(|number| (min..=max).contains(number))
        .ok_or(bad("it has a number that is missing or out of range"))
}

fn whole_or(value: Option<&Value>, default: usize, min: usize, max: usize) -> Result<usize> {
    if value.is_none() {
        Ok(default)
    } else {
        whole(value, min, max)
    }
}

/// The item another part of the file points to.
fn target<'a, T>(items: &'a [T], index: Option<&Value>) -> Result<&'a T> {
    let index = index
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok());
    index
        .and_then(|index| items.get(index))
        .ok_or(bad("it refers to something that isn't there"))
}

fn numbers<const N: usize>(
    value: Option<&Value>,
    default: [f64; N],
    min: f64,
    max: f64,
) -> Result<[f64; N]> {
    let Some(value) = value else {
        return Ok(default);
    };
    let items = value
        .as_array()
        .filter(|items| items.len() == N)
        .ok_or(bad("it has malformed numbers"))?;
    let mut found = [0.0; N];
    for (slot, item) in found.iter_mut().zip(items) {
        *slot = item
            .as_f64()
            .filter(|n| (min..=max).contains(n))
            .ok_or(bad("it has a number that is out of range"))?;
    }
    Ok(found)
}

/// Whether the file really says something here, rather than leaving it out or empty.
fn present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(entries)) => !entries.is_empty(),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::Bool(true)) => true,
    }
}

fn split_glb(bytes: &[u8]) -> Result<(Value, Vec<u8>)> {
    let damaged = "it is incomplete or damaged";
    let word = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    need(
        bytes.starts_with(b"glTF") && word(4) == Some(2) && word(8) == Some(bytes.len()),
        damaged,
    )?;
    let (mut at, mut chunks) = (12, Vec::new());
    while at < bytes.len() {
        let size = word(at)
            .filter(|size| *size > 0 && size.is_multiple_of(4))
            .ok_or(bad(damaged))?;
        let kind = bytes.get(at + 4..at + 8).ok_or(bad(damaged))?;
        let data = bytes.get(at + 8..at + 8 + size).ok_or(bad(damaged))?;
        need(chunks.len() < 2, damaged)?;
        chunks.push((kind, data));
        at += 8 + size;
    }
    let [(b"JSON", text), (b"BIN\0", data)] = chunks[..] else {
        return Err(bad(damaged));
    };
    need(text.len() <= MAX_JSON, "its description is too large")?;
    Ok((json::read(text).ok_or(bad(damaged))?, data.to_vec()))
}

/// Decodes `data:<kind>;base64,…`. Anything else, such as a file name, is refused.
fn embedded(
    uri: Option<&Value>,
    kinds: &[&'static str],
    limit: usize,
) -> Result<(&'static str, Vec<u8>)> {
    let outside = "it needs another file; save it as .glb instead";
    let uri = uri.and_then(Value::as_str).ok_or(bad(outside))?;
    let (kind, text) = kinds
        .iter()
        .find_map(|kind| {
            Some((
                *kind,
                uri.strip_prefix("data:")?
                    .strip_prefix(kind)?
                    .strip_prefix(";base64,")?,
            ))
        })
        .ok_or(bad(outside))?;
    need(
        text.len() <= limit.div_ceil(3) * 4,
        "it has too much data inside",
    )?;
    // Some writers leave stray bits in the last character, which don't change the data.
    let decoder = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    let data = decoder
        .decode(text)
        .map_err(|_| bad("its embedded data is damaged"))?;
    need(
        !data.is_empty() && data.len() <= limit,
        "its embedded data has the wrong size",
    )?;
    Ok((kind, data))
}

/// Turns `.gltf` into the same shape as `.glb`: one block of data, with images at the end.
fn split_gltf(bytes: &[u8]) -> Result<(Value, Vec<u8>)> {
    let mut doc = json::read(bytes).ok_or(bad("it is incomplete or damaged"))?;
    let root = doc
        .as_object_mut()
        .ok_or(bad("it is incomplete or damaged"))?;
    let one = "it must have exactly one block of data inside";
    need(list(root, "buffers", 1)?.len() == 1, one)?;
    let buffer = root["buffers"][0].as_object_mut().ok_or(bad(one))?;
    let declared = whole(buffer.get("byteLength"), 1, MAX_GLTF_BYTES)?;
    let kinds = ["application/octet-stream", "application/gltf-buffer"];
    let (_, mut data) = embedded(buffer.remove("uri").as_ref(), &kinds, declared)?;
    need(
        data.len() == declared,
        "its embedded data has the wrong size",
    )?;

    let mut views = list(root, "bufferViews", MAX_VIEWS)?.to_vec();
    // Checked before images are added, so no view can reach into them.
    for view in &views {
        let view = object(Some(view), "it has a malformed data block")?;
        let start = whole_or(view.get("byteOffset"), 0, 0, declared)?;
        whole(view.get("byteLength"), 1, declared - start)?;
    }
    list(root, "images", 256)?;
    if let Some(Value::Array(images)) = root.get_mut("images") {
        for image in images {
            let image = image
                .as_object_mut()
                .ok_or(bad("it has a malformed image"))?;
            let Some(uri) = image.remove("uri") else {
                continue;
            };
            need(
                !image.contains_key("bufferView"),
                "it has an image stored twice",
            )?;
            let (kind, pixels) =
                embedded(Some(&uri), &["image/png", "image/jpeg"], MAX_IMAGE_BYTES)?;
            need(
                image.get("mimeType").is_none_or(|named| named == kind),
                "it has an image of the wrong kind",
            )?;
            data.resize(data.len().next_multiple_of(4), 0);
            need(
                data.len() + pixels.len() <= MAX_GLTF_BYTES && views.len() < MAX_VIEWS,
                "it has too much data inside",
            )?;
            image.insert("mimeType".into(), kind.into());
            image.insert("bufferView".into(), views.len().into());
            views.push(json!({"buffer": 0, "byteOffset": data.len(), "byteLength": pixels.len()}));
            data.extend(pixels);
        }
    }
    root.insert("bufferViews".into(), views.into());
    root["buffers"][0]["byteLength"] = data.len().into();
    // Counted with everything but plain ASCII written as \uXXXX, like the Python version does.
    let escaped = |c: char| match c {
        ' '..='~' => 1,
        c => 6 * c.len_utf16(),
    };
    let size: usize = doc.to_string().chars().map(escaped).sum();
    need(size <= MAX_JSON, "its description is too large")?;
    Ok((doc, data))
}

/// Refuses other versions, links to anything outside, and absurdly deep or large descriptions.
fn check_document(doc: &Value) -> Result<&Json> {
    let root = object(Some(doc), "it is incomplete or damaged")?;
    let version = root.get("asset").and_then(|asset| asset.get("version"));
    need(
        version.is_some_and(|version| version == "2.0"),
        "it isn't glTF version 2.0",
    )?;
    let (mut todo, mut seen) = (vec![(doc, 0)], 0);
    while let Some((value, depth)) = todo.pop() {
        seen += 1;
        need(
            seen <= 600_000 && depth <= 48,
            "its description is too large",
        )?;
        match value {
            Value::Object(entries) => {
                let links = entries.keys().any(|key| key.eq_ignore_ascii_case("uri"));
                need(!links, "it needs another file; save it as .glb instead")?;
                todo.extend(entries.values().map(|value| (value, depth + 1)));
            }
            Value::Array(items) => todo.extend(items.iter().map(|value| (value, depth + 1))),
            _ => {}
        }
    }
    Ok(root)
}

#[derive(Clone, Copy)]
struct View {
    start: usize,
    size: usize,
    stride: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Component {
    I8,
    U8,
    I16,
    U16,
    U32,
    F32,
}

impl Component {
    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::U32 | Self::F32 => 4,
        }
    }
}

/// A table of numbers in the file's data. Its place has been checked, so reading can't fail.
#[derive(Clone, Copy)]
struct Accessor {
    component: Component,
    /// 1 for single numbers, 2 to 4 for that many per row.
    width: usize,
    normalized: bool,
    count: usize,
    start: usize,
    stride: usize,
}

struct Buffers {
    data: Vec<u8>,
    views: Vec<View>,
    accessors: Vec<Accessor>,
}

impl Buffers {
    fn new(root: &Json, data: Vec<u8>) -> Result<Self> {
        let [buffer] = list(root, "buffers", 1)? else {
            return Err(bad("it must have exactly one block of data inside"));
        };
        let buffer = object(Some(buffer), "it has a malformed data block")?;
        let size = whole(buffer.get("byteLength"), 1, data.len())?;
        need(
            data.len() - size <= 3,
            "its embedded data has the wrong size",
        )?;

        let mut views = Vec::new();
        for view in list(root, "bufferViews", MAX_VIEWS)? {
            let view = object(Some(view), "it has a malformed data block")?;
            whole(view.get("buffer"), 0, 0)?;
            let start = whole_or(view.get("byteOffset"), 0, 0, size)?;
            let length = whole(view.get("byteLength"), 1, size - start)?;
            let stride = view
                .get("byteStride")
                .map(|stride| whole(Some(stride), 4, 252))
                .transpose()?;
            need(
                stride.is_none_or(|stride| stride.is_multiple_of(4)),
                "it has a malformed data block",
            )?;
            views.push(View {
                start,
                size: length,
                stride,
            });
        }
        let mut accessors = Vec::new();
        for item in list(root, "accessors", 8192)? {
            let item = object(Some(item), "it has a malformed table")?;
            need(!item.contains_key("sparse"), "it uses sparse tables")?;
            let view = target(&views, item.get("bufferView"))?;
            let component = match item.get("componentType").and_then(Value::as_u64) {
                Some(5120) => Component::I8,
                Some(5121) => Component::U8,
                Some(5122) => Component::I16,
                Some(5123) => Component::U16,
                Some(5125) => Component::U32,
                Some(5126) => Component::F32,
                _ => return Err(bad("it has a table of an unknown kind")),
            };
            let width = match item.get("type").and_then(Value::as_str) {
                Some("SCALAR") => 1,
                Some("VEC2") => 2,
                Some("VEC3") => 3,
                Some("VEC4") => 4,
                _ => return Err(bad("it has a table of an unknown kind")),
            };
            let normalized = match item.get("normalized") {
                None | Some(Value::Bool(false)) => false,
                Some(Value::Bool(true)) => !matches!(component, Component::U32 | Component::F32),
                _ => return Err(bad("it has a malformed table")),
            };
            need(
                normalized || item.get("normalized") != Some(&Value::Bool(true)),
                "it has a malformed table",
            )?;
            let count = whole(item.get("count"), 1, MAX_TRIANGLES * 3)?;
            let offset = whole_or(item.get("byteOffset"), 0, 0, view.size)?;
            let row = width * component.size();
            let stride = view.stride.unwrap_or(row);
            let start = view.start + offset;
            let aligned =
                offset.is_multiple_of(component.size()) && start.is_multiple_of(component.size());
            let fits = stride >= row && offset + (count - 1) * stride + row <= view.size;
            need(aligned && fits, "it has a table that doesn't fit its data")?;
            accessors.push(Accessor {
                component,
                width,
                normalized,
                count,
                start,
                stride,
            });
        }
        Ok(Self {
            data,
            views,
            accessors,
        })
    }

    fn table(&self, index: Option<&Value>) -> Result<Accessor> {
        target(&self.accessors, index).copied()
    }

    fn value(&self, table: &Accessor, row: usize, column: usize) -> f64 {
        let at = table.start + row * table.stride + column * table.component.size();
        let b = &self.data[at..];
        match table.component {
            Component::I8 => f64::from(b[0] as i8),
            Component::U8 => f64::from(b[0]),
            Component::I16 => f64::from(i16::from_le_bytes([b[0], b[1]])),
            Component::U16 => f64::from(u16::from_le_bytes([b[0], b[1]])),
            Component::U32 => f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            Component::F32 => f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        }
    }

    fn row<const N: usize>(&self, table: &Accessor, row: usize) -> [f64; N] {
        std::array::from_fn(|column| self.value(table, row, column))
    }
}

/// Coordinates or colours: floats, or whole numbers that stand for 0 to 1. Gives what to divide by.
fn fraction_scale(table: &Accessor) -> Option<f64> {
    match (table.component, table.normalized) {
        (Component::F32, _) => Some(1.0),
        (Component::U8, true) => Some(255.0),
        (Component::U16, true) => Some(65535.0),
        _ => None,
    }
}

struct Images<'a> {
    images: &'a [Value],
    textures: &'a [Value],
    samplers: &'a [Value],
    decoded: HashMap<usize, Arc<Image>>,
    pixels_left: u32,
}

impl<'a> Images<'a> {
    fn new(root: &'a Json, buffers: &Buffers) -> Result<Self> {
        let (images, textures) = (list(root, "images", 256)?, list(root, "textures", 256)?);
        let samplers = list(root, "samplers", 256)?;
        for image in images {
            let image = object(Some(image), "it has a malformed image")?;
            let kind = image.get("mimeType").and_then(Value::as_str);
            let known = matches!(
                kind,
                Some("image/png" | "image/jpeg" | "image/webp" | "image/ktx2")
            );
            need(known, "it has an image of an unknown kind")?;
            target(&buffers.views, image.get("bufferView"))?;
        }
        for texture in textures {
            let texture = object(Some(texture), "it has a malformed texture")?;
            for (key, items) in [("source", images), ("sampler", samplers)] {
                if texture.contains_key(key) {
                    target(items, texture.get(key))?;
                }
            }
        }
        for item in samplers {
            sampler(item)?;
        }
        Ok(Self {
            images,
            textures,
            samplers,
            decoded: HashMap::new(),
            pixels_left: MAX_PIXELS,
        })
    }

    /// Decodes PNG and JPEG to plain pixels, so nothing else hidden in the file is kept.
    fn decode(&mut self, index: usize, buffers: &Buffers) -> Result<Option<Arc<Image>>> {
        if let Some(image) = self.decoded.get(&index) {
            return Ok(Some(image.clone()));
        }
        let item = &self.images[index];
        let view = target(&buffers.views, item.get("bufferView"))?;
        let bytes = Cursor::new(&buffers.data[view.start..view.start + view.size]);
        let too_large = "it has an image that is too large";
        let damaged = |_| bad("it has a damaged image");
        let usable = || {
            need(
                view.stride.is_none() && view.size <= MAX_IMAGE_BYTES,
                too_large,
            )
        };
        let mut fits = |(width, height): (u32, u32)| {
            let small = width.max(height) <= MAX_IMAGE_SIDE && width.min(height) > 0;
            need(small && width * height <= self.pixels_left, too_large)?;
            self.pixels_left -= width * height;
            Ok(())
        };
        let image = match item["mimeType"].as_str() {
            Some("image/png") => {
                usable()?;
                let decoder = PngDecoder::new(bytes).map_err(damaged)?;
                need(
                    !decoder.is_apng().map_err(damaged)?,
                    "it has an animated image",
                )?;
                fits(decoder.dimensions())?;
                DynamicImage::from_decoder(decoder)
            }
            Some("image/jpeg") => {
                usable()?;
                let decoder = JpegDecoder::new(bytes).map_err(damaged)?;
                fits(decoder.dimensions())?;
                DynamicImage::from_decoder(decoder)
            }
            _ => return Ok(None),
        };
        let pixels = image.map_err(damaged)?.into_rgb8();
        let image = Arc::new(Image {
            width: pixels.width(),
            height: pixels.height(),
            rgb: pixels.into_raw(),
        });
        self.decoded.insert(index, image.clone());
        Ok(Some(image))
    }

    fn texture(
        &mut self,
        binding: &Json,
        attributes: &Json,
        faces: &[[u32; 3]],
        buffers: &Buffers,
    ) -> Result<Option<Texture>> {
        let texture = target(self.textures, binding.get("index"))?;
        let Some(source) = texture.get("source") else {
            return Ok(None);
        };
        if present(binding.get("extensions")) {
            return Ok(None);
        }
        let set = whole_or(binding.get("texCoord"), 0, 0, 15)?;
        let places = attributes
            .get(&format!("TEXCOORD_{set}"))
            .ok_or(bad("it has a texture without a position"))?;
        let table = buffers.table(Some(places))?;
        let scale = fraction_scale(&table)
            .filter(|_| table.width == 2)
            .ok_or(bad("it has malformed texture positions"))?;
        let place = |index: u32| {
            buffers
                .row::<2>(&table, index as usize)
                .map(|value| (value / scale) as f32)
        };
        let corners: Vec<_> = faces.iter().map(|face| face.map(place)).collect();
        // `contains` is also false for NaN.
        let usable = corners
            .iter()
            .flatten()
            .flatten()
            .all(|value| (-10_000.0..=10_000.0).contains(value));
        need(usable, "it has malformed texture positions")?;
        let Some(image) = self.decode(whole(Some(source), 0, usize::MAX)?, buffers)? else {
            return Ok(None);
        };
        let sampler = match texture.get("sampler") {
            Some(index) => sampler(target(self.samplers, Some(index))?)?,
            None => Sampler::default(),
        };
        Ok(Some(Texture {
            image,
            corners,
            sampler,
        }))
    }
}

fn sampler(item: &Value) -> Result<Sampler> {
    let item = object(Some(item), "it has a malformed texture")?;
    let option = |key: &str, known: &[u32]| match item.get(key) {
        None => Ok(None),
        Some(value) => {
            let found = known
                .iter()
                .copied()
                .find(|option| value.as_u64() == Some(u64::from(*option)));
            found.map(Some).ok_or(bad("it has a malformed texture"))
        }
    };
    const WRAP: [u32; 3] = [33071, 33648, 10497];
    Ok(Sampler {
        magnify: option("magFilter", &[9728, 9729])?,
        minify: option("minFilter", &[9728, 9729, 9984, 9985, 9986, 9987])?,
        wrap_s: option("wrapS", &WRAP)?,
        wrap_t: option("wrapT", &WRAP)?,
    })
}

struct Material<'a> {
    colour: [f64; 4],
    texture: Option<&'a Json>,
}

/// Also reports whether any material has effects we don't show.
fn read_materials<'a>(root: &'a Json, textures: &[Value]) -> Result<(Vec<Material<'a>>, bool)> {
    let (mut materials, mut effects) = (Vec::new(), false);
    for material in list(root, "materials", 1024)? {
        let malformed = "it has a malformed material";
        let material = object(Some(material), malformed)?;
        let surface = match material.get("pbrMetallicRoughness") {
            None => None,
            surface => Some(object(surface, malformed)?),
        };
        let surface = |key: &str| surface.and_then(|surface| surface.get(key));
        for binding in [
            surface("baseColorTexture"),
            surface("metallicRoughnessTexture"),
            material.get("normalTexture"),
            material.get("emissiveTexture"),
            material.get("occlusionTexture"),
        ] {
            if binding.is_some() {
                target(textures, object(binding, malformed)?.get("index"))?;
            }
        }
        const EFFECTS: [&str; 7] = [
            "alphaMode",
            "emissiveFactor",
            "extensions",
            "doubleSided",
            "normalTexture",
            "emissiveTexture",
            "occlusionTexture",
        ];
        effects |= EFFECTS.iter().any(|key| material.contains_key(*key))
            || surface("metallicRoughnessTexture").is_some();
        materials.push(Material {
            colour: numbers(surface("baseColorFactor"), [1.0; 4], 0.0, 1.0)?,
            texture: surface("baseColorTexture").and_then(Value::as_object),
        });
    }
    Ok((materials, effects))
}

/// glTF stores the amount of light. Screens and colour pickers use sRGB.
fn to_srgb([r, g, b, a]: [f64; 4]) -> Colour {
    let curve = |v: f64| {
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    [curve(r), curve(g), curve(b), a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8)
}

struct Part {
    mesh: Arc<Mesh>,
    colour: Option<Colour>,
    corner_colours: Option<CornerColours>,
    texture: Option<Arc<Texture>>,
}

struct Reader<'a> {
    buffers: &'a Buffers,
    materials: Vec<Material<'a>>,
    images: Images<'a>,
    triangles: usize,
    /// Tables whose every row has been checked, with what for, and how many more rows we'll check.
    checked: HashSet<(u64, &'static str)>,
    rows_left: usize,
    /// Something about the look of the model was left out.
    effects: bool,
}

impl Reader<'_> {
    /// Checks every number in a table, used or not. Files often share one table between many
    /// parts, so each is only checked once for each `reason` to refuse it.
    fn check_rows(
        &mut self,
        index: Option<&Value>,
        table: &Accessor,
        usable: impl Fn(f64) -> bool,
        reason: &'static str,
    ) -> Result<()> {
        let index = index.and_then(Value::as_u64).unwrap_or(u64::MAX);
        // One table can be both positions and colours, which have different limits.
        if !self.checked.insert((index, reason)) {
            return Ok(());
        }
        self.rows_left = self
            .rows_left
            .checked_sub(table.count)
            .ok_or(bad("it describes the same data too many times"))?;
        let mut values =
            (0..table.count).flat_map(|row| (0..table.width).map(move |column| (row, column)));
        need(
            values.all(|(row, column)| usable(self.buffers.value(table, row, column))),
            reason,
        )
    }

    fn part(&mut self, item: &Value) -> Result<Part> {
        let item = object(Some(item), "it has a malformed mesh")?;
        let triangles = item
            .get("mode")
            .is_none_or(|mode| mode.as_f64() == Some(4.0));
        need(
            triangles && !item.contains_key("targets"),
            "it has lines, points or moving shapes",
        )?;
        let attributes = object(item.get("attributes"), "it has a malformed mesh")?;
        need(attributes.len() <= 24, "it has a malformed mesh")?;
        let points = self.buffers.table(attributes.get("POSITION"))?;
        need(
            points.component == Component::F32 && points.width == 3,
            "it has malformed positions",
        )?;
        for index in attributes.values() {
            need(
                self.buffers.table(Some(index))?.count == points.count,
                "it has a malformed mesh",
            )?;
        }

        let corners: Vec<u32> = match item.get("indices") {
            None => (0..points.count as u32).collect(),
            index => {
                let table = self.buffers.table(index)?;
                let whole = matches!(
                    table.component,
                    Component::U8 | Component::U16 | Component::U32
                );
                need(
                    whole && table.width == 1 && !table.normalized,
                    "it has a malformed mesh",
                )?;
                (0..table.count)
                    .map(|row| self.buffers.value(&table, row, 0) as u32)
                    .collect()
            }
        };
        let (faces, rest) = corners.as_chunks::<3>();
        need(rest.is_empty(), "it has an incomplete triangle")?;
        self.triangles += faces.len();
        need(
            self.triangles <= MAX_MODEL_TRIANGLES,
            "it has too many triangles",
        )?;
        let usable = |metres: f64| (metres * 1000.0).abs() <= MAX_COORDINATE;
        self.check_rows(
            attributes.get("POSITION"),
            &points,
            usable,
            "it has a part too far away",
        )?;
        need(
            corners
                .iter()
                .all(|corner| (*corner as usize) < points.count),
            "it refers to something that isn't there",
        )?;
        need(faces.len() <= MAX_TRIANGLES, "it has too many triangles")?;
        // From metres with Y up to millimetres with Z up. Only the corners in use, because other
        // parts may share the same table.
        let vertices: Vec<_> = corners
            .iter()
            .map(|corner| {
                let [x, y, z] = self.buffers.row::<3>(&points, *corner as usize);
                [x * 1000.0, z * -1000.0, y * 1000.0]
            })
            .collect();
        let in_order: Vec<_> = (0..faces.len() as u32)
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect();
        let mesh = Arc::new(Mesh::new(&vertices, &in_order)?);

        let material = match item.get("material") {
            None => None,
            index => Some(target(&self.materials, index)?),
        };
        let base = material.map_or([1.0; 4], |material| material.colour);
        let colour = material.map(|material| to_srgb(material.colour));
        let binding = material.and_then(|material| material.texture);
        let corner_colours = self.corner_colours(attributes, faces, base)?;
        let texture = match binding {
            None => None,
            Some(binding) => self
                .images
                .texture(binding, attributes, faces, self.buffers)?
                .map(Arc::new),
        };
        Ok(Part {
            mesh,
            colour,
            corner_colours,
            texture,
        })
    }

    fn corner_colours(
        &mut self,
        attributes: &Json,
        faces: &[[u32; 3]],
        base: [f64; 4],
    ) -> Result<Option<CornerColours>> {
        let Some(index) = attributes.get("COLOR_0") else {
            return Ok(None);
        };
        let malformed = "it has malformed colours";
        let table = self.buffers.table(Some(index))?;
        let scale = fraction_scale(&table)
            .filter(|_| table.width >= 3)
            .ok_or(bad(malformed))?;
        if faces.len() > MAX_PAINTED {
            self.effects = true;
            return Ok(None);
        }
        self.check_rows(
            Some(index),
            &table,
            |value| (0.0..=1.0).contains(&(value / scale)),
            malformed,
        )?;
        let colour = |corner: u32| {
            let mut colour = [1.0; 4];
            for column in 0..table.width {
                colour[column] =
                    self.buffers.value(&table, corner as usize, column) / scale * base[column];
            }
            to_srgb(colour)
        };
        let faces = faces.iter().map(|face| face.map(colour));
        Ok(Some(Arc::new((0..).zip(faces).collect())))
    }
}

fn node_transform(node: &Json) -> Result<Transform> {
    const LIMIT: f64 = 1_000_000.0;
    let own = if node.contains_key("matrix") {
        let mixed = ["translation", "rotation", "scale"]
            .iter()
            .any(|key| node.contains_key(*key));
        need(!mixed, "it places a part in two ways at once")?;
        // Listed column by column.
        let m = numbers::<16>(node.get("matrix"), [0.0; 16], -LIMIT, LIMIT)?;
        need(
            [m[3], m[7], m[11], m[15]] == [0.0, 0.0, 0.0, 1.0],
            "it has a distorted part",
        )?;
        std::array::from_fn(|row| std::array::from_fn(|column| m[column * 4 + row]))
    } else {
        let t = numbers(node.get("translation"), [0.0; 3], -LIMIT, LIMIT)?;
        let q = numbers(node.get("rotation"), [0.0, 0.0, 0.0, 1.0], -1.001, 1.001)?;
        let s = numbers(node.get("scale"), [1.0; 3], -LIMIT, LIMIT)?;
        let length = q.iter().map(|value| value * value).sum::<f64>().sqrt();
        need((length - 1.0).abs() <= 0.001, "it has a malformed rotation")?;
        let [x, y, z, w] = q.map(|value| value / length);
        [
            [
                (1.0 - 2.0 * (y * y + z * z)) * s[0],
                2.0 * (x * y - z * w) * s[1],
                2.0 * (x * z + y * w) * s[2],
                t[0],
            ],
            [
                2.0 * (x * y + z * w) * s[0],
                (1.0 - 2.0 * (x * x + z * z)) * s[1],
                2.0 * (y * z - x * w) * s[2],
                t[1],
            ],
            [
                2.0 * (x * z - y * w) * s[0],
                2.0 * (y * z + x * w) * s[1],
                (1.0 - 2.0 * (x * x + y * y)) * s[2],
                t[2],
            ],
        ]
    };
    const TO_PLATE: [[f64; 4]; 3] = [
        [1000.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, -1000.0, 0.0],
        [0.0, 1000.0, 0.0, 0.0],
    ];
    const FROM_PLATE: [[f64; 4]; 3] = [
        [0.001, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.001, 0.0],
        [0.0, -0.001, 0.0, 0.0],
    ];
    Transform::new(multiply(&multiply(&TO_PLATE, &own), &FROM_PLATE))
}

struct Nodes<'a> {
    nodes: Vec<&'a Json>,
    transforms: Vec<Transform>,
    children: Vec<Vec<usize>>,
    /// Where to start in the scene the file shows.
    roots: Vec<usize>,
    scenes: usize,
}

fn read_nodes<'a>(root: &'a Json, meshes: &[Vec<Part>]) -> Result<Nodes<'a>> {
    let items = list(root, "nodes", 1024)?;
    let (mut nodes, mut transforms, mut children) = (Vec::new(), Vec::new(), Vec::new());
    let mut parents = vec![None; items.len()];
    let index = |value: &Value| {
        whole(Some(value), 0, items.len().wrapping_sub(1)).and_then(|index| {
            need(
                index < items.len(),
                "it refers to something that isn't there",
            )?;
            Ok(index)
        })
    };
    for (i, node) in items.iter().enumerate() {
        let node = object(Some(node), "it has a malformed part")?;
        need(
            !node.contains_key("skin") && !node.contains_key("weights"),
            "it is animated",
        )?;
        transforms.push(node_transform(node)?);
        if node.contains_key("mesh") {
            target(meshes, node.get("mesh"))?;
        }
        let inside = list(node, "children", 1024)?
            .iter()
            .map(&index)
            .collect::<Result<Vec<_>>>()?;
        for child in &inside {
            need(
                parents[*child].replace(i).is_none(),
                "it has a part inside two others",
            )?;
        }
        children.push(inside);
        nodes.push(node);
    }
    for i in 0..items.len() {
        let (mut current, mut depth) = (i, 1);
        while let Some(parent) = parents[current] {
            // A loop never ends, so it runs into this limit too.
            need(depth < 32, "its parts are nested too deeply")?;
            (current, depth) = (parent, depth + 1);
        }
    }
    let scenes = list(root, "scenes", 128)?;
    let mut starts = Vec::new();
    for scene in scenes {
        let listed = list(
            object(Some(scene), "it has a malformed scene")?,
            "nodes",
            1024,
        )?;
        let listed = listed.iter().map(&index).collect::<Result<Vec<_>>>()?;
        let mut seen = HashSet::new();
        need(
            listed
                .iter()
                .all(|i| parents[*i].is_none() && seen.insert(*i)),
            "it has a malformed scene",
        )?;
        starts.push(listed);
    }
    let roots = if scenes.is_empty() && !root.contains_key("scene") {
        (0..items.len()).filter(|i| parents[*i].is_none()).collect()
    } else {
        target(&starts, Some(root.get("scene").unwrap_or(&json!(0))))?.clone()
    };
    Ok(Nodes {
        nodes,
        transforms,
        children,
        roots,
        scenes: scenes.len(),
    })
}

impl Model {
    pub fn from_glb(bytes: &[u8]) -> Result<Self> {
        need(bytes.len() <= MAX_GLTF_BYTES, "it is larger than 512 MiB")?;
        let (doc, data) = split_glb(bytes)?;
        read(&doc, data)
    }

    pub fn from_gltf(bytes: &[u8]) -> Result<Self> {
        need(bytes.len() <= MAX_GLTF_BYTES, "it is larger than 512 MiB")?;
        let (doc, data) = split_gltf(bytes)?;
        read(&doc, data)
    }
}

fn read(doc: &Value, data: Vec<u8>) -> Result<Model> {
    let root = check_document(doc)?;
    need(
        !present(root.get("extensionsRequired")),
        "it needs a glTF extension",
    )?;
    need(
        !present(root.get("skins")) && !present(root.get("animations")),
        "it is animated",
    )?;
    let buffers = Buffers::new(root, data)?;
    let images = Images::new(root, &buffers)?;
    let (materials, effects) = read_materials(root, images.textures)?;
    let effects = effects || present(root.get("extensionsUsed"));
    let mut reader = Reader {
        buffers: &buffers,
        materials,
        images,
        triangles: 0,
        checked: HashSet::new(),
        rows_left: MAX_ROWS,
        effects,
    };
    let mut meshes = Vec::new();
    for mesh in list(root, "meshes", MAX_OBJECTS)? {
        let mesh = object(Some(mesh), "it has a malformed mesh")?;
        need(!mesh.contains_key("weights"), "it is animated")?;
        let parts = list(mesh, "primitives", MAX_OBJECTS)?;
        need(!parts.is_empty(), "it has an empty mesh")?;
        meshes.push(
            parts
                .iter()
                .map(|part| reader.part(part))
                .collect::<Result<Vec<_>>>()?,
        );
    }
    let nodes = read_nodes(root, &meshes)?;

    let mut objects = Vec::new();
    let (mut triangles_left, mut painted_left) = (MAX_MODEL_TRIANGLES, MAX_PAINTED);
    let mut pending: Vec<_> = nodes
        .roots
        .iter()
        .rev()
        .map(|i| (*i, Transform::IDENTITY))
        .collect();
    while let Some((i, parent)) = pending.pop() {
        let transform = parent.after(&nodes.transforms[i])?;
        let node = nodes.nodes[i];
        let parts = if node.contains_key("mesh") {
            target(&meshes, node.get("mesh"))?.as_slice()
        } else {
            &[]
        };
        for (j, part) in parts.iter().enumerate() {
            let count = part.mesh.triangles().len();
            need(
                objects.len() < MAX_OBJECTS && count <= triangles_left,
                "it has too many parts",
            )?;
            triangles_left -= count;
            part.mesh.placed_bounds(&transform)?;
            let mut corner_colours = part.corner_colours.clone();
            if corner_colours.is_some() {
                if count <= painted_left {
                    painted_left -= count;
                } else {
                    corner_colours = None;
                    reader.effects = true;
                }
            }
            let name = node.get("name").and_then(Value::as_str);
            objects.push(Object {
                name: clean_name(name, &format!("Node {}", i + 1)),
                colour: part.colour,
                corner_colours,
                texture: part.texture.clone(),
                ..Object::new(
                    part.mesh.clone(),
                    transform,
                    Source::Gltf { node: i, part: j },
                )
            });
        }
        pending.extend(
            nodes.children[i]
                .iter()
                .rev()
                .map(|child| (*child, transform)),
        );
    }
    need(!objects.is_empty(), "it has nothing to print")?;
    let findings = findings(&reader, &objects, nodes.scenes);
    Ok(Model {
        plates: vec![Plate::only(objects.len())],
        objects,
        findings,
        source_unit: "m".to_owned(),
        ..Model::default()
    })
}

fn findings(reader: &Reader<'_>, objects: &[Object], scenes: usize) -> Vec<Finding> {
    use Status::{Transformed, Unsupported};
    let textured = objects.iter().any(|object| object.texture.is_some());
    let unused_images = reader.images.images.len() > reader.images.decoded.len();
    let unused_textures = !reader.images.textures.is_empty() && !textured;
    [
        (
            true,
            "coordinateFrame",
            Transformed,
            "Turned so Z is up, and converted from metres to millimetres.",
        ),
        (
            textured,
            "baseColorTextures",
            Transformed,
            "Textures are for display only. They don't choose a filament.",
        ),
        (
            unused_images || unused_textures,
            "otherTextures",
            Unsupported,
            "Some images aren't shown. The original file keeps them.",
        ),
        (
            reader.effects,
            "rendering",
            Unsupported,
            "Some surface effects or colours aren't shown. The original file keeps them.",
        ),
        (
            scenes > 1,
            "otherScenes",
            Unsupported,
            "Only the main scene was imported.",
        ),
    ]
    .into_iter()
    .filter(|(applies, ..)| *applies)
    .map(|(_, feature, status, detail)| Finding::new(feature, status, detail))
    .collect()
}
