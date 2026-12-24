//! What an importer makes of a file that can hold several objects.

use crate::gltf::MAX_IMAGE_SIDE;
use crate::{Mesh, Transform};
use image::{
    DynamicImage, ExtendedColorType, ImageDecoder as _, ImageEncoder as _,
    codecs::png::{PngDecoder, PngEncoder},
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap, io::Cursor, sync::Arc};

pub const MAX_OBJECTS: usize = 128;
/// Counts a shared mesh once for each object that uses it.
pub const MAX_MODEL_TRIANGLES: usize = 4_000_000;
/// Painted triangles in the whole model.
pub const MAX_PAINTED: usize = 30_000;

/// Red, green, blue and opacity.
pub type Colour = [u8; 4];

/// Colours for the three corners of some triangles, by triangle number.
pub type CornerColours = Arc<BTreeMap<u32, [Colour; 3]>>;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    pub objects: Vec<Object>,
    pub plates: Vec<Plate>,
    pub filaments: Vec<Filament>,
    /// Print settings the file suggests. They're only shown, never used.
    pub settings: BTreeMap<&'static str, f64>,
    /// The unit the file was made in, as the file names it.
    pub source_unit: String,
    /// What was changed or left out, for the user to read.
    pub findings: Vec<Finding>,
    /// Parts of the file that weren't read at all.
    pub unread_parts: Vec<String>,
    /// For a 3MF file that Studio wrote.
    pub notes: Option<Notes>,
}

/// What Studio wrote into a 3MF file about its own project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notes {
    /// As it's in the file. Nothing has looked at it yet.
    pub json: Vec<u8>,
    /// The SHA-256 of the model in the same file, to see whether the notes are still about it.
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plate {
    pub id: String,
    pub name: Option<String>,
    /// Positions in [`Model::objects`].
    pub objects: Vec<usize>,
}

impl Plate {
    /// The plate for a file that doesn't have any.
    pub(crate) fn only(objects: usize) -> Self {
        Self {
            id: "1".to_owned(),
            name: None,
            objects: (0..objects).collect(),
        }
    }
}

/// A filament the model asks for. The user still picks a real spool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filament {
    /// Such as `PLA`, or `unknown`.
    pub material: &'static str,
    pub name: Option<String>,
    pub colour: Colour,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub name: String,
    pub transform: Transform,
    pub mesh: Arc<Mesh>,
    pub role: Role,
    pub printable: bool,
    /// A position in [`Model::filaments`].
    pub filament: Option<usize>,
    /// Triangles that use a different filament from the rest.
    pub face_filaments: Arc<BTreeMap<u32, usize>>,
    pub colour: Option<Colour>,
    pub corner_colours: Option<CornerColours>,
    /// Another slicer's painting, kept as it was written because we can't interpret it.
    pub vendor_paint: Arc<BTreeMap<u32, BTreeMap<&'static str, String>>>,
    /// Another slicer's use for this part, when it isn't a normal one. Such parts never print.
    pub vendor_role: Option<String>,
    pub texture: Option<Arc<Texture>>,
    pub source: Source,
}

impl Object {
    pub(crate) fn new(mesh: Arc<Mesh>, transform: Transform, source: Source) -> Self {
        Self {
            name: String::new(),
            transform,
            mesh,
            role: Role::Model,
            printable: true,
            filament: None,
            face_filaments: Arc::default(),
            colour: None,
            corner_colours: None,
            vendor_paint: Arc::default(),
            vendor_role: None,
            texture: None,
            source,
        }
    }
}

/// What a 3MF file says an object is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Model,
    Support,
    SolidSupport,
    Surface,
    Other,
}

/// Which part of the file an object came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Source {
    Gltf { node: usize, part: usize },
    ThreeMf(Assembly),
}

/// Where an object sits in the file's tree of parts, so the tree can be shown and written back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assembly {
    /// Counts the things the file asks to print, from 0.
    pub build: usize,
    pub root_id: usize,
    pub root_name: String,
    pub root_transform: Transform,
    /// The steps from there to this object.
    pub path: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub index: usize,
    pub name: String,
    pub transform: Transform,
}

/// Only for display. It says nothing about which filament to print with.
#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
    pub image: Arc<Image>,
    /// Where each corner of each triangle sits on the image.
    pub corners: Vec<[[f32; 2]; 3]>,
    pub sampler: Sampler,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// The glTF numbers for how to enlarge, shrink and repeat an image, when the file gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Sampler {
    pub magnify: Option<u32>,
    pub minify: Option<u32>,
    pub wrap_s: Option<u32>,
    pub wrap_t: Option<u32>,
}

impl Image {
    /// The picture as a PNG file.
    pub fn to_png(&self) -> Option<Vec<u8>> {
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&self.rgb, self.width, self.height, ExtendedColorType::Rgb8)
            .ok()?;
        Some(png)
    }

    /// Reads what [`Image::to_png`] wrote. `None` if it's damaged, or larger than any picture here.
    pub fn from_png(file: &[u8]) -> Option<Self> {
        let decoder = PngDecoder::new(Cursor::new(file)).ok()?;
        let (width, height) = decoder.dimensions();
        if width.max(height) > MAX_IMAGE_SIDE || width.min(height) == 0 {
            return None;
        }
        let pixels = DynamicImage::from_decoder(decoder).ok()?.into_rgb8();
        Some(Self {
            width,
            height,
            rgb: pixels.into_raw(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub feature: Cow<'static, str>,
    pub status: Status,
    pub detail: &'static str,
}

impl Finding {
    pub(crate) fn new(
        feature: impl Into<Cow<'static, str>>,
        status: Status,
        detail: &'static str,
    ) -> Self {
        Self {
            feature: feature.into(),
            status,
            detail,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Retained,
    Transformed,
    Unsupported,
}

/// Whether a character shows up when printed. Accents that join another letter do.
pub(crate) fn is_visible(c: char) -> bool {
    // Debug text escapes exactly the characters that don't show. The leading letter keeps it
    // from escaping accents too.
    matches!(c, '"' | '\'' | '\\') || format!("x{c}").escape_debug().count() == 2
}

/// A space that isn't the usual one. Line breaks and tabs aren't spaces here.
fn is_odd_space(c: char) -> bool {
    c != ' ' && c.is_whitespace() && !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}')
}

/// A name from a file, without anything invisible, or `default` if nothing is left.
pub fn clean_name(name: Option<&str>, default: &str) -> String {
    let name: String = name
        .unwrap_or_default()
        .chars()
        .take(160)
        // Such as the space that keeps two words on one line.
        .map(|c| if is_odd_space(c) { ' ' } else { c })
        .filter(|c| is_visible(*c))
        .collect();
    match name.trim() {
        "" => default.to_owned(),
        name => name.to_owned(),
    }
}
