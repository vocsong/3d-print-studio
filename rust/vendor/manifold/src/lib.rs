//! Joins, cuts and simplifies closed solids, using Studio's copy of the Manifold C++ library.
//!
//! C++ exceptions, including running out of memory, come back as an [`Error`].

use cxx::UniquePtr;
use std::fmt;

#[cxx::bridge(namespace = "studio")]
mod ffi {
    struct Triangles {
        corners: Vec<f32>,
        triangles: Vec<u32>,
    }

    /// Closed lines, one after another. `lengths` says how many points each has.
    struct Outlines {
        points: Vec<f64>,
        lengths: Vec<usize>,
    }

    struct Halves {
        front: UniquePtr<Shape>,
        back: UniquePtr<Shape>,
    }

    unsafe extern "C++" {
        include!("studio-manifold/src/shim.h");

        type Shape;
        fn is_empty(self: &Shape) -> Result<bool>;
        fn volume(self: &Shape) -> Result<f64>;
        fn triangle_count(self: &Shape) -> Result<usize>;

        fn from_mesh(vertices: &[f32], triangles: &[u32]) -> Result<UniquePtr<Shape>>;
        fn to_mesh(shape: &Shape) -> Result<Triangles>;
        fn simplify(shape: &Shape, tolerance: f64) -> Result<UniquePtr<Shape>>;
        fn split(shape: &Shape, x: f64, y: f64, z: f64, offset: f64) -> Result<Halves>;
        fn slice(shape: &Shape, height: f64) -> Result<Outlines>;

        fn cuboid(x: f64, y: f64, z: f64) -> Result<UniquePtr<Shape>>;
        fn cylinder(height: f64, radius: f64, sides: i32) -> Result<UniquePtr<Shape>>;
        fn sphere(radius: f64, sides: i32) -> Result<UniquePtr<Shape>>;
        fn transform(shape: &Shape, columns: &[f64]) -> Result<UniquePtr<Shape>>;

        type Batch;
        fn new_batch() -> Result<UniquePtr<Batch>>;
        fn add(self: Pin<&mut Batch>, shape: &Shape) -> Result<()>;
        fn join(self: &Batch) -> Result<UniquePtr<Shape>>;
        fn subtract(self: &Batch) -> Result<UniquePtr<Shape>>;
        fn intersect(self: &Batch) -> Result<UniquePtr<Shape>>;
    }
}

/// Manifold couldn't do it: the mesh isn't a closed solid, or the computer ran out of memory.
#[derive(Debug)]
pub struct Error(cxx::Exception);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Error {}

impl From<cxx::Exception> for Error {
    fn from(error: cxx::Exception) -> Self {
        Self(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Everything inside any of the solids.
    Join,
    /// The first solid without the others.
    Subtract,
    /// Only what's inside all of them.
    Intersect,
}

/// A closed solid, which may be empty.
pub struct Solid(UniquePtr<ffi::Shape>);

impl Solid {
    /// Triangles must share corners. Two corners at the same place aren't treated as one.
    pub fn new(vertices: &[[f32; 3]], triangles: &[[u32; 3]]) -> Result<Self, Error> {
        let shape = ffi::from_mesh(vertices.as_flattened(), triangles.as_flattened())?;
        Ok(Self(shape))
    }

    /// From zero to these lengths.
    pub fn cuboid([x, y, z]: [f64; 3]) -> Result<Self, Error> {
        Ok(Self(ffi::cuboid(x, y, z)?))
    }

    /// Stands on zero, around the Z axis.
    pub fn cylinder(height: f64, radius: f64, sides: i32) -> Result<Self, Error> {
        Ok(Self(ffi::cylinder(height, radius, sides)?))
    }

    /// Its middle is at zero.
    pub fn sphere(radius: f64, sides: i32) -> Result<Self, Error> {
        Ok(Self(ffi::sphere(radius, sides)?))
    }

    /// Three columns that turn and stretch, then one that moves.
    pub fn transform(&self, columns: [[f64; 3]; 4]) -> Result<Self, Error> {
        Ok(Self(ffi::transform(&self.0, columns.as_flattened())?))
    }

    pub fn translate(&self, by: [f64; 3]) -> Result<Self, Error> {
        self.transform([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], by])
    }

    pub fn is_empty(&self) -> Result<bool, Error> {
        Ok(self.0.is_empty()?)
    }

    /// Negative if the solid is inside out.
    pub fn volume(&self) -> Result<f64, Error> {
        Ok(self.0.volume()?)
    }

    pub fn triangle_count(&self) -> Result<usize, Error> {
        Ok(self.0.triangle_count()?)
    }

    pub fn mesh(&self) -> Result<(Vec<[f32; 3]>, Vec<[u32; 3]>), Error> {
        let mesh = ffi::to_mesh(&self.0)?;
        let (corners, _) = mesh.corners.as_chunks();
        let (triangles, _) = mesh.triangles.as_chunks();
        Ok((corners.to_vec(), triangles.to_vec()))
    }

    /// Removes detail that moves the surface by less than `tolerance`.
    pub fn simplify(&self, tolerance: f64) -> Result<Self, Error> {
        Ok(Self(ffi::simplify(&self.0, tolerance)?))
    }

    /// The parts in front of and behind the plane at `offset` along `normal`, which must have
    /// length 1.
    pub fn split(&self, normal: [f64; 3], offset: f64) -> Result<(Self, Self), Error> {
        let [x, y, z] = normal;
        let halves = ffi::split(&self.0, x, y, z, offset)?;
        Ok((Self(halves.front), Self(halves.back)))
    }

    /// The rims of a level cut at this height, as closed lines. Holes go around the other way.
    pub fn slice(&self, height: f64) -> Result<Vec<Vec<[f64; 2]>>, Error> {
        let outlines = ffi::slice(&self.0, height)?;
        let mut rest = outlines.points.as_chunks().0;
        let mut lines = Vec::with_capacity(outlines.lengths.len());
        for length in outlines.lengths {
            let (line, after) = rest.split_at(length);
            lines.push(line.to_vec());
            rest = after;
        }
        Ok(lines)
    }

    /// Only the part that's inside the other one too.
    pub fn inside(&self, other: &Self) -> Result<Self, Error> {
        Self::combine_all(Operation::Intersect, &[self, other])
    }

    pub fn combine(operation: Operation, solids: &[Self]) -> Result<Self, Error> {
        Self::combine_all(operation, &solids.iter().collect::<Vec<_>>())
    }

    fn combine_all(operation: Operation, solids: &[&Self]) -> Result<Self, Error> {
        let mut batch = ffi::new_batch()?;
        for solid in solids {
            batch.pin_mut().add(&solid.0)?;
        }
        Ok(Self(match operation {
            Operation::Join => batch.join()?,
            Operation::Subtract => batch.subtract()?,
            Operation::Intersect => batch.intersect()?,
        }))
    }
}
