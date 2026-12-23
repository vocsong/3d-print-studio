//! Exact CAD solids, in millimetres.
//!
//! Every [`Solid`] has passed the same checks: OCCT calls it valid, it has a positive
//! volume and it stays within the face limit. Nothing here returns an unchecked shape.
//!
//! Everything can be called from any thread. Calls that use OCCT wait for each other.

mod step;
mod turn;

pub use step::check_step;

use cadrum::{DMat3, DQuat, DVec3, Step, SurfaceKind, Tessellation};
use std::fmt;

pub const MAX_FILE_BYTES: usize = 24 * 1024 * 1024;
pub const MAX_FACES: usize = 4096;
const MIN_VOLUME: f64 = 1e-12;
/// Sizes and positions we pass to OCCT, in millimetres. Below about 1e-7 its constructors throw,
/// and an exception there would end the whole program.
const MIN_LENGTH: f64 = 1e-3;
const MAX_LENGTH: f64 = 1e6;

fn usable_length(value: f64) -> bool {
    (MIN_LENGTH..=MAX_LENGTH).contains(&value)
}

fn usable_point(point: DVec3) -> bool {
    point.is_finite() && point.abs().max_element() <= MAX_LENGTH
}

#[derive(Debug, Clone, PartialEq)]
pub enum CadError {
    TooLarge,
    /// The STEP file was refused before the CAD library saw it. Completes the sentence "This
    /// STEP file can't be used: …".
    Step(&'static str),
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
            Self::Step(reason) => write!(f, "This STEP file can't be used: {reason}."),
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

pub struct Solid(cadrum::Solid);

impl Clone for Solid {
    fn clone(&self) -> Self {
        let _turn = turn::take();
        Self(self.0.clone())
    }
}

impl Solid {
    fn checked(inner: cadrum::Solid) -> Result<Self, CadError> {
        let faces = inner.iter_face().count();
        if faces > MAX_FACES {
            return Err(CadError::TooManyFaces(faces));
        }
        // Check validity first: measuring a broken shape isn't safe.
        if !inner.is_valid().map_err(kernel)? {
            return Err(CadError::Invalid);
        }
        let volume = inner.volume();
        if !volume.is_finite() || volume <= MIN_VOLUME {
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
    /// unusable. OCCT repairs some faults while reading. It only sees files that pass
    /// [`check_step`].
    pub fn from_step(bytes: &[u8]) -> Result<Vec<Self>, CadError> {
        check_step(bytes)?;
        let _turn = turn::take();
        Self::checked_all(cadrum::Solid::read_step(&mut &*bytes, Step::default()).map_err(kernel)?)
    }

    pub fn to_step(&self) -> Result<Vec<u8>, CadError> {
        Self::all_to_step(std::slice::from_ref(self))
    }

    /// One STEP file with all of these in it, in millimetres.
    pub fn all_to_step(solids: &[Self]) -> Result<Vec<u8>, CadError> {
        let _turn = turn::take();
        let mut out = Vec::new();
        let solids = solids.iter().map(|solid| &solid.0);
        cadrum::Solid::write_step(solids, &mut out, Step::default()).map_err(kernel)?;
        Ok(out)
    }

    /// Reads OCCT's binary B-rep format. No repair happens here, so a damaged solid is refused.
    pub fn from_brep(bytes: &[u8]) -> Result<Vec<Self>, CadError> {
        let _turn = turn::take();
        if bytes.len() > MAX_FILE_BYTES {
            return Err(CadError::TooLarge);
        }
        Self::checked_all(cadrum::Solid::read_brep(&mut &*bytes).map_err(kernel)?)
    }

    pub fn to_brep(&self) -> Result<Vec<u8>, CadError> {
        let _turn = turn::take();
        let mut out = Vec::new();
        cadrum::Solid::write_brep([&self.0], &mut out).map_err(kernel)?;
        Ok(out)
    }

    /// A box with one corner at the origin.
    pub fn cuboid(size: [f64; 3]) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !size.into_iter().all(usable_length) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::cube(DVec3::ZERO, DVec3::from_array(size)))
    }

    /// A cylinder from `start` along `axis`, whose length is the height.
    pub fn cylinder(start: [f64; 3], axis: [f64; 3], radius: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        let (start, axis) = (DVec3::from_array(start), DVec3::from_array(axis));
        if !usable_point(start) || !usable_length(axis.length()) || !usable_length(radius) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::cylinder(radius, axis).translate(start))
    }

    /// A ball around the origin.
    pub fn sphere(radius: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !usable_length(radius) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::sphere(radius))
    }

    /// Everything inside any of them. Solids that don't touch stay apart.
    pub fn join(solids: &[Self]) -> Result<Vec<Self>, CadError> {
        // Each clause takes in the solid with that number, counted from 1.
        let all: Vec<i64> = (1..=solids.len() as i64).flat_map(|n| [n, 0]).collect();
        Self::boolean(solids, &all)
    }

    /// The first without the others. That can leave several pieces, or none.
    pub fn subtract(solids: &[Self]) -> Result<Vec<Self>, CadError> {
        let first = (1..=solids.len() as i64).map(|n| if n == 1 { 1 } else { -n });
        Self::boolean(solids, &first.chain([0]).collect::<Vec<_>>())
    }

    fn boolean(solids: &[Self], clauses: &[i64]) -> Result<Vec<Self>, CadError> {
        let _turn = turn::take();
        let inner = solids.iter().map(|solid| &solid.0);
        let made = cadrum::Solid::boolean_build(inner, clauses).map_err(kernel)?;
        made.into_iter().map(Self::checked).collect()
    }

    /// Moves, turns, mirrors and scales it. The rows are the first three of a 4×4 matrix, which has
    /// to scale by the same amount in every direction.
    pub fn placed(&self, rows: &[[f64; 4]; 3]) -> Result<Self, CadError> {
        let _turn = turn::take();
        let column = |axis: usize| DVec3::new(rows[0][axis], rows[1][axis], rows[2][axis]);
        let columns = DMat3::from_cols(column(0), column(1), column(2));
        let scale = columns.determinant().abs().cbrt();
        let turned = columns * (1.0 / scale);
        let even = (turned.transpose() * turned).abs_diff_eq(DMat3::IDENTITY, 1e-9);
        if !(1e-6..=1e6).contains(&scale) || !even || !usable_point(column(3)) {
            return Err(CadError::Invalid);
        }
        let mirrored = turned.determinant() < 0.0;
        let mut solid = self.0.scale(DVec3::ZERO, scale);
        let mut turned = turned;
        if mirrored {
            solid = solid.mirror(DVec3::ZERO, DVec3::X);
            turned.x_axis = -turned.x_axis;
        }
        let (axis, angle) = DQuat::from_mat3(&turned).to_axis_angle();
        Self::checked(solid.rotate(DVec3::ZERO, axis, angle).translate(column(3)))
    }

    /// Removes `tool`. Fails if that leaves nothing or splits the solid.
    pub fn cut(&self, tool: &Self) -> Result<Self, CadError> {
        let _turn = turn::take();
        let left = (&self.0 - &tool.0).build_vec().map_err(kernel)?;
        match <[_; 1]>::try_from(left) {
            Ok([solid]) => Self::checked(solid),
            Err(_) => Err(CadError::Invalid),
        }
    }

    /// Turns the solid about an axis through the origin, by the right-hand rule.
    pub fn rotated(&self, axis: [f64; 3], radians: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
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
        let _turn = turn::take();
        if !usable_length(radius) {
            return Err(CadError::Invalid);
        }
        Self::checked(
            self.0
                .fillet_edges(radius, self.upright_edges())
                .map_err(kernel)?,
        )
    }

    /// Bevels the edges that run straight up.
    pub fn chamfer_upright_edges(&self, distance: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !usable_length(distance) {
            return Err(CadError::Invalid);
        }
        Self::checked(
            self.0
                .chamfer_edges(distance, self.upright_edges())
                .map_err(kernel)?,
        )
    }

    pub fn volume(&self) -> f64 {
        let _turn = turn::take();
        self.0.volume()
    }

    /// The exact extent of the surfaces, without the padding OCCT normally adds.
    pub fn bounds(&self) -> Result<Bounds, CadError> {
        let _turn = turn::take();
        let [x0, y0, z0, x1, y1, z1] = self.0.exact_bounds().map_err(kernel)?;
        Ok(Bounds {
            min: [x0, y0, z0],
            max: [x1, y1, z1],
        })
    }

    pub fn faces(&self) -> Vec<Face> {
        let _turn = turn::take();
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

    /// Triangles with the detail the Python version uses: 5% of each edge's size and 0.15 rad.
    /// Neighbouring faces don't share vertices.
    pub fn mesh(&self) -> Result<Mesh, CadError> {
        let _turn = turn::take();
        let detail = Tessellation {
            deflection_linear: 0.05,
            deflection_angular: 0.15,
            relative_linear: true,
        };
        let mesh = cadrum::Solid::mesh([&self.0], detail).map_err(kernel)?;
        Ok(Mesh {
            vertices: mesh.vertices.iter().map(|v| v.to_array()).collect(),
            triangles: mesh.indices.as_chunks().0.to_vec(),
        })
    }
}
