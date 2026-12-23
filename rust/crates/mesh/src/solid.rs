//! Changes that need a closed solid: joining, subtracting, cutting and simplifying.
//!
//! Every result is checked again after rounding to the 32-bit coordinates that get stored.

use crate::{
    MAX_COORDINATE, MAX_TRIANGLES, Mesh, MeshError, Transform,
    report::{dot, wide},
};
use studio_manifold::{Operation, Solid};

/// Anything smaller, in cubic millimetres, counts as empty.
const SMALLEST_VOLUME: f64 = 1e-12;

const NOT_CLOSED: MeshError = MeshError::Edit(
    "the model isn't a closed solid with its outside facing out. Repairing it may help",
);
const UNFINISHED: MeshError = MeshError::Edit("the calculation didn't finish");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combine {
    /// Everything inside any of the solids.
    Join,
    /// The first solid without the others.
    Subtract,
    /// Only what's inside all of them.
    Intersect,
}

/// Which side of a cut to keep. The front is the side its direction points to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    Front,
    Back,
    Both,
}

impl Mesh {
    /// The mesh where the transform puts it. A mirrored mesh still faces outward.
    pub fn placed(&self, transform: &Transform) -> Result<Self, MeshError> {
        let vertices: Vec<_> = self
            .vertices()
            .iter()
            .map(|vertex| transform.apply(wide(*vertex)))
            .collect();
        if !transform.mirrors() {
            return Self::new(&vertices, self.triangles());
        }
        let turned: Vec<_> = self
            .triangles()
            .iter()
            .map(|&[a, b, c]| [c, b, a])
            .collect();
        Self::new(&vertices, &turned)
    }

    /// Joins, subtracts or intersects two to eight solids.
    pub fn combine(how: Combine, solids: &[Self]) -> Result<Self, MeshError> {
        if !(2..=8).contains(&solids.len()) {
            return Err(MeshError::Edit("it needs two to eight objects"));
        }
        let solids = solids
            .iter()
            .map(Self::to_solid)
            .collect::<Result<Vec<_>, _>>()?;
        let operation = match how {
            Combine::Join => Operation::Join,
            Combine::Subtract => Operation::Subtract,
            Combine::Intersect => Operation::Intersect,
        };
        Self::from_solid(&Solid::combine(operation, &solids).map_err(|_| UNFINISHED)?)
    }

    /// Cuts along the plane through `point` that faces along `direction`. When both sides are
    /// kept, the front comes first.
    pub fn cut(
        &self,
        point: [f64; 3],
        direction: [f64; 3],
        keep: Keep,
    ) -> Result<Vec<Self>, MeshError> {
        let length = dot(direction, direction).sqrt();
        let usable = |value: &f64| (-MAX_COORDINATE..=MAX_COORDINATE).contains(value);
        if length < 1e-8 || !point.iter().chain(&direction).all(usable) {
            return Err(MeshError::Edit("the cut needs a position and a direction"));
        }
        let normal = direction.map(|value| value / length);
        let (front, back) = self
            .to_solid()?
            .split(normal, dot(normal, point))
            .map_err(|_| UNFINISHED)?;
        let empty = |solid: &Solid| solid.is_empty().map_err(|_| UNFINISHED);
        if empty(&front)? || empty(&back)? {
            return Err(MeshError::Edit("the cut doesn't go through the model"));
        }
        match keep {
            Keep::Front => Ok(vec![Self::from_solid(&front)?]),
            Keep::Back => Ok(vec![Self::from_solid(&back)?]),
            Keep::Both => Ok(vec![Self::from_solid(&front)?, Self::from_solid(&back)?]),
        }
    }

    /// Uses fewer triangles where that moves the surface by less than `tolerance` millimetres.
    pub fn simplify(&self, tolerance: f64) -> Result<Self, MeshError> {
        if !(0.0001..=2.0).contains(&tolerance) {
            return Err(MeshError::Edit(
                "the tolerance must be between 0.0001 and 2 mm",
            ));
        }
        Self::from_solid(
            &self
                .to_solid()?
                .simplify(tolerance)
                .map_err(|_| UNFINISHED)?,
        )
    }

    /// For joining and cutting. Fails unless the mesh is closed and faces outward.
    pub fn to_solid(&self) -> Result<Solid, MeshError> {
        let solid = Solid::new(self.vertices(), self.triangles()).map_err(|_| NOT_CLOSED)?;
        if solid.volume().map_err(|_| UNFINISHED)? > SMALLEST_VOLUME {
            Ok(solid)
        } else {
            Err(NOT_CLOSED)
        }
    }

    /// Fails if nothing is left, or if it isn't closed any more once its coordinates are rounded.
    pub fn from_solid(solid: &Solid) -> Result<Self, MeshError> {
        if solid.volume().map_err(|_| UNFINISHED)? <= SMALLEST_VOLUME {
            return Err(MeshError::Edit("nothing would be left"));
        }
        // Checked before copying the triangles out.
        if solid.triangle_count().map_err(|_| UNFINISHED)? > MAX_TRIANGLES {
            return Err(MeshError::TooManyTriangles);
        }
        let (vertices, triangles) = solid.mesh().map_err(|_| UNFINISHED)?;
        let vertices: Vec<_> = vertices.into_iter().map(wide).collect();
        let mesh = Self::new(&vertices, &triangles)?;
        if mesh.report().volume.is_none() {
            return Err(MeshError::Edit(
                "the result has details too small to store accurately",
            ));
        }
        Ok(mesh)
    }
}
