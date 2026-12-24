//! Triangle meshes, in millimetres, and the files they come in.

mod bambu;
mod edges;
mod gltf;
mod json;
mod model;
mod package;
mod pieces;
mod repair;
mod report;
mod solid;
mod stl;
mod surface;
mod threemf;
mod transform;
pub mod xml;

pub use gltf::MAX_GLTF_BYTES;
pub use model::{
    Assembly, Colour, CornerColours, Filament, Finding, Image, MAX_MODEL_TRIANGLES, MAX_OBJECTS,
    MAX_PAINTED, Model, Notes, Object, Plate, Role, Sampler, Source, Status, Step, Texture,
    clean_name,
};
pub use package::{MAX_3MF_BYTES, MAX_NOTES, MAX_PART, Package, PackageLimits, STUDIO_NOTES};
pub use repair::{Repair, Repaired};
pub use report::{Bounds, Report};
pub use solid::{Combine, Keep};
pub use studio_manifold::Solid;
pub use surface::Surface;
pub use threemf::fingerprint;
pub use transform::Transform;

use std::fmt;

/// In one shape. Much of what people download has more than a few hundred thousand.
pub const MAX_TRIANGLES: usize = 2_000_000;
/// No coordinate may be further than this from the origin.
pub const MAX_COORDINATE: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshError {
    NoTriangles,
    TooManyTriangles,
    /// A coordinate isn't a number, or is too far from the origin.
    BadCoordinate,
    MissingVertex,
    /// Every triangle is a line or a point.
    Flat,
    /// The file isn't an STL, or part of it is missing or malformed.
    BadStl,
    /// An object is squashed flat, or stretched or moved too far.
    BadTransform,
    /// The glTF file can't be used. Completes the sentence "This glTF file can't be used: …".
    Gltf(&'static str),
    /// The same, for a 3MF file.
    ThreeMf(&'static str),
    /// The change can't be made. Completes the sentence "This can't be done: …".
    Edit(&'static str),
}

impl fmt::Display for MeshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gltf(reason) => return write!(f, "This glTF file can't be used: {reason}."),
            Self::ThreeMf(reason) => return write!(f, "This 3MF file can't be used: {reason}."),
            Self::Edit(reason) => return write!(f, "This can't be done: {reason}."),
            Self::NoTriangles => "The model has no triangles.",
            Self::TooManyTriangles => {
                "The model has more than 2,000,000 triangles. Simplify it in another program first."
            }
            Self::BadCoordinate => "The model has a coordinate that isn't usable.",
            Self::MissingVertex => "The model refers to a corner that doesn't exist.",
            Self::Flat => "The model is completely flat.",
            Self::BadStl => "This isn't a complete STL file.",
            Self::BadTransform => "An object is squashed flat, or placed too far away.",
        })
    }
}

impl std::error::Error for MeshError {}

/// The unit a file's numbers are in. STL files don't say, so the user picks one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Unit {
    Micron,
    Millimetre,
    Centimetre,
    Metre,
    Inch,
    Foot,
}

impl Unit {
    pub fn in_millimetres(self) -> f64 {
        match self {
            Self::Micron => 0.001,
            Self::Millimetre => 1.0,
            Self::Centimetre => 10.0,
            Self::Metre => 1000.0,
            Self::Inch => 25.4,
            Self::Foot => 304.8,
        }
    }
}

/// Triangles that share corners. Coordinates are 32-bit, because that's what gets stored, and
/// every measurement uses the stored values.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
}

impl Mesh {
    /// Joins corners at the same place and drops unused ones. Triangles keep their order,
    /// because painted faces refer to them by number.
    pub fn new(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> Result<Self, MeshError> {
        if triangles.is_empty() {
            return Err(MeshError::NoTriangles);
        }
        if triangles.len() > MAX_TRIANGLES || vertices.len() > MAX_TRIANGLES * 3 {
            return Err(MeshError::TooManyTriangles);
        }
        // `contains` is also false for NaN.
        let usable = |value: &f64| (-MAX_COORDINATE..=MAX_COORDINATE).contains(value);
        if !vertices.iter().flatten().all(usable) {
            return Err(MeshError::BadCoordinate);
        }
        let corner = |index: u32| {
            let vertex = vertices
                .get(index as usize)
                .ok_or(MeshError::MissingVertex)?;
            // Adding zero turns -0 into 0, so the two count as the same place.
            Ok(vertex.map(|value| value as f32 + 0.0))
        };
        let corners = triangles
            .iter()
            .map(|&[a, b, c]| Ok([corner(a)?, corner(b)?, corner(c)?]))
            .collect::<Result<Vec<_>, MeshError>>()?;

        let order = |a: &[f32; 3], b: &[f32; 3]| {
            a[0].total_cmp(&b[0])
                .then(a[1].total_cmp(&b[1]))
                .then(a[2].total_cmp(&b[2]))
        };
        let mut joined: Vec<[f32; 3]> = corners.iter().flatten().copied().collect();
        joined.sort_unstable_by(order);
        joined.dedup();
        let index = |corner: &[f32; 3]| {
            let found = joined.binary_search_by(|other| order(other, corner));
            found.expect("every corner was added") as u32
        };
        let triangles = corners
            .iter()
            .map(|[a, b, c]| [index(a), index(b), index(c)])
            .collect();
        let mesh = Self {
            vertices: joined,
            triangles,
        };
        if mesh
            .corners()
            .all(|corners| report::is_degenerate(&corners))
        {
            return Err(MeshError::Flat);
        }
        Ok(mesh)
    }

    /// The same corners with other triangles.
    pub(crate) fn with_triangles(&self, triangles: &[[u32; 3]]) -> Result<Self, MeshError> {
        let vertices: Vec<_> = self.vertices.iter().map(|v| v.map(f64::from)).collect();
        Self::new(&vertices, triangles)
    }

    pub fn vertices(&self) -> &[[f32; 3]] {
        &self.vertices
    }

    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    /// The corners of each triangle, in order.
    pub fn corners(&self) -> impl Iterator<Item = [[f32; 3]; 3]> + '_ {
        self.triangles
            .iter()
            .map(|triangle| triangle.map(|index| self.vertices[index as usize]))
    }
}
