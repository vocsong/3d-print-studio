//! Exact CAD solids, in millimetres.
//!
//! Every [`Solid`] has passed the same checks: OCCT calls it valid, it has a positive
//! volume and it stays within the face limit. Nothing here returns an unchecked shape.

use cadrum::{DVec3, Step, SurfaceKind, Tessellation};
use std::fmt;

pub const MAX_FILE_BYTES: usize = 24 * 1024 * 1024;
pub const MAX_FACES: usize = 4096;
const MIN_VOLUME: f64 = 1e-12;

#[derive(Debug, Clone, PartialEq)]
pub enum CadError {
    TooLarge,
    /// OCCT couldn't read, write or build the shape.
    Kernel(String),
    NoSolid,
    Invalid,
    TooManyFaces(usize),
}

impl fmt::Display for CadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "The CAD file is larger than 24 MiB."),
            Self::Kernel(detail) => write!(f, "The CAD engine couldn't process this: {detail}"),
            Self::NoSolid => write!(f, "The file has no solid."),
            Self::Invalid => write!(f, "The shape isn't a valid closed solid."),
            Self::TooManyFaces(n) => {
                write!(f, "The solid has {n} faces; the limit is {MAX_FACES}.")
            }
        }
    }
}

impl std::error::Error for CadError {}

fn kernel(error: impl fmt::Display) -> CadError {
    CadError::Kernel(error.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FaceKind {
    Plane,
    Cylinder,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub kind: FaceKind,
    pub area: f64,
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[usize; 3]>,
}

#[derive(Clone)]
pub struct Solid(cadrum::Solid);

impl Solid {
    fn checked(inner: cadrum::Solid) -> Result<Self, CadError> {
        let faces = inner.iter_face().count();
        if faces > MAX_FACES {
            return Err(CadError::TooManyFaces(faces));
        }
        let volume = inner.volume();
        if !inner.is_valid() || !volume.is_finite() || volume <= MIN_VOLUME {
            return Err(CadError::Invalid);
        }
        Ok(Self(inner))
    }

    fn checked_all(solids: Vec<cadrum::Solid>) -> Result<Vec<Self>, CadError> {
        if solids.is_empty() {
            return Err(CadError::NoSolid);
        }
        solids.into_iter().map(Self::checked).collect()
    }

    /// Reads every solid in a STEP file, converting its units to millimetres. Fails if any is
    /// unusable. OCCT repairs some faults while reading.
    ///
    /// This doesn't screen the file's text. The importer must do that before calling it.
    pub fn from_step(bytes: &[u8]) -> Result<Vec<Self>, CadError> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(CadError::TooLarge);
        }
        Self::checked_all(cadrum::Solid::read_step(&mut &*bytes, Step::default()).map_err(kernel)?)
    }

    pub fn to_step(&self) -> Result<Vec<u8>, CadError> {
        let mut out = Vec::new();
        cadrum::Solid::write_step([&self.0], &mut out, Step::default()).map_err(kernel)?;
        Ok(out)
    }

    /// Reads OCCT's binary B-rep format. No repair happens here, so a damaged solid is refused.
    pub fn from_brep(bytes: &[u8]) -> Result<Vec<Self>, CadError> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(CadError::TooLarge);
        }
        Self::checked_all(cadrum::Solid::read_brep(&mut &*bytes).map_err(kernel)?)
    }

    pub fn to_brep(&self) -> Result<Vec<u8>, CadError> {
        let mut out = Vec::new();
        cadrum::Solid::write_brep([&self.0], &mut out).map_err(kernel)?;
        Ok(out)
    }

    /// A box with one corner at the origin.
    pub fn cuboid(size: [f64; 3]) -> Result<Self, CadError> {
        if !size.iter().all(|side| side.is_finite() && *side > 0.0) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::cube(DVec3::ZERO, DVec3::from_array(size)))
    }

    /// A cylinder from `start` along `axis`, whose length is the height.
    pub fn cylinder(start: [f64; 3], axis: [f64; 3], radius: f64) -> Result<Self, CadError> {
        let (start, axis) = (DVec3::from_array(start), DVec3::from_array(axis));
        let usable = start.is_finite() && axis.is_finite() && radius.is_finite();
        if !usable || radius <= 0.0 || axis.length() < 1e-8 {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::cylinder(radius, axis).translate(start))
    }

    /// Removes `tool`. Fails if that leaves nothing or splits the solid.
    pub fn cut(&self, tool: &Self) -> Result<Self, CadError> {
        let left = (&self.0 - &tool.0).build_vec().map_err(kernel)?;
        match <[_; 1]>::try_from(left) {
            Ok([solid]) => Self::checked(solid),
            Err(_) => Err(CadError::Invalid),
        }
    }

    /// Turns the solid about an axis through the origin, by the right-hand rule.
    pub fn rotated(&self, axis: [f64; 3], radians: f64) -> Result<Self, CadError> {
        let axis = DVec3::from_array(axis);
        if !axis.is_finite() || axis.length() < 1e-8 || !radians.is_finite() {
            return Err(CadError::Invalid);
        }
        Self::checked(self.0.clone().rotate(DVec3::ZERO, axis, radians))
    }

    fn upright_edges(&self) -> impl Iterator<Item = &cadrum::Edge> {
        self.0.iter_edge().filter(|edge| {
            let along = edge.end_point() - edge.start_point();
            along.x.abs() < 1e-9 && along.y.abs() < 1e-9 && along.z.abs() > 1e-9
        })
    }

    /// Rounds the edges that run straight up.
    pub fn fillet_upright_edges(&self, radius: f64) -> Result<Self, CadError> {
        Self::checked(
            self.0
                .fillet_edges(radius, self.upright_edges())
                .map_err(kernel)?,
        )
    }

    /// Bevels the edges that run straight up.
    pub fn chamfer_upright_edges(&self, distance: f64) -> Result<Self, CadError> {
        Self::checked(
            self.0
                .chamfer_edges(distance, self.upright_edges())
                .map_err(kernel)?,
        )
    }

    pub fn volume(&self) -> f64 {
        self.0.volume()
    }

    /// The exact extent of the surfaces, without the padding OCCT normally adds.
    pub fn bounds(&self) -> Bounds {
        let [x0, y0, z0, x1, y1, z1] = self.0.exact_bounds();
        Bounds {
            min: [x0, y0, z0],
            max: [x1, y1, z1],
        }
    }

    pub fn faces(&self) -> Vec<Face> {
        self.0
            .iter_face()
            .map(|face| Face {
                kind: match face.surface().map(|surface| surface.kind) {
                    Some(SurfaceKind::Plane) => FaceKind::Plane,
                    Some(SurfaceKind::Cylinder { .. }) => FaceKind::Cylinder,
                    _ => FaceKind::Other,
                },
                area: face.area(),
            })
            .collect()
    }

    /// Triangles within 0.05 mm and 0.15 rad of the surface, as the Python version uses.
    /// Neighbouring faces don't share vertices.
    pub fn mesh(&self) -> Result<Mesh, CadError> {
        let detail = Tessellation {
            deflection_linear: 0.05,
            deflection_angular: 0.15,
            relative_linear: false,
        };
        let mesh = cadrum::Solid::mesh([&self.0], detail).map_err(kernel)?;
        Ok(Mesh {
            vertices: mesh.vertices.iter().map(|v| v.to_array()).collect(),
            triangles: mesh.indices.as_chunks().0.to_vec(),
        })
    }
}
