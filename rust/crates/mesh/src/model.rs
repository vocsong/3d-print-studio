//! What an importer makes of a file that can hold several objects.

use crate::{Mesh, Transform};
use std::sync::Arc;

pub const MAX_OBJECTS: usize = 128;
/// Counts a shared mesh once for each object that uses it.
pub const MAX_MODEL_TRIANGLES: usize = 500_000;
/// Painted triangles in the whole model.
pub const MAX_PAINTED: usize = 30_000;

/// Red, green, blue and opacity.
pub type Colour = [u8; 4];

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub objects: Vec<Object>,
    /// What was changed or left out, for the user to read.
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub name: String,
    pub transform: Transform,
    pub mesh: Arc<Mesh>,
    pub colour: Option<Colour>,
    /// A colour for each corner of each triangle.
    pub corner_colours: Option<Arc<Vec<[Colour; 3]>>>,
    pub texture: Option<Arc<Texture>>,
    /// Which part of the file this came from: a node, and a piece of its mesh.
    pub source: [usize; 2],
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sampler {
    pub magnify: Option<u32>,
    pub minify: Option<u32>,
    pub wrap_s: Option<u32>,
    pub wrap_t: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding {
    pub feature: &'static str,
    pub status: Status,
    pub detail: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Transformed,
    Unsupported,
}

/// A name from a file, without anything invisible, or `default` if nothing is left.
pub(crate) fn clean_name(name: Option<&str>, default: String) -> String {
    let visible = |c: &char| {
        // Debug text escapes exactly the characters that don't show. The leading letter keeps
        // it from escaping accents too, which are fine after another character.
        matches!(c, '"' | '\'' | '\\') || format!("x{c}").escape_debug().count() == 2
    };
    let name: String = name
        .unwrap_or_default()
        .chars()
        .take(160)
        .filter(visible)
        .collect();
    match name.trim() {
        "" => default,
        name => name.to_owned(),
    }
}
