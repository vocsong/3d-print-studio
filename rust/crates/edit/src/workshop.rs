//! Where edits get shapes from, and where they put new ones.

use crate::{EditError, Result};
use std::sync::Arc;
use studio_mesh::Mesh;

/// Reads and writes the files that hold shapes. `F` is how the scene names them.
pub trait Workshop<F> {
    fn mesh(&mut self, file: &F) -> Result<Arc<Mesh>>;

    fn add_mesh(&mut self, mesh: Mesh) -> Result<F>;
    /// An exact CAD shape.
    fn solid(&mut self, file: &F) -> Result<studio_cad::Solid>;
    fn add_solid(&mut self, solid: &studio_cad::Solid) -> Result<F>;

    /// Where a picture sits on a mesh: six 32-bit numbers a triangle.
    fn bytes(&mut self, file: &F) -> Result<Vec<u8>>;
    fn add_bytes(&mut self, bytes: Vec<u8>) -> Result<F>;
}

/// Finds the mesh in a file.
pub type FindMesh<'a, F> = &'a dyn Fn(&F) -> Option<Arc<Mesh>>;

/// Enough for moving things around, but it can't make anything new.
pub(crate) struct ReadOnly<'a, F>(pub FindMesh<'a, F>);

fn not_here<T>() -> Result<T> {
    Err(EditError::new("This change needs Studio's helper."))
}

impl<F> Workshop<F> for ReadOnly<'_, F> {
    fn mesh(&mut self, file: &F) -> Result<Arc<Mesh>> {
        (self.0)(file)
            .ok_or_else(|| EditError::new("A shape hasn't been read yet. Try again in a moment."))
    }

    fn add_mesh(&mut self, _: Mesh) -> Result<F> {
        not_here()
    }

    fn solid(&mut self, _: &F) -> Result<studio_cad::Solid> {
        not_here()
    }

    fn add_solid(&mut self, _: &studio_cad::Solid) -> Result<F> {
        not_here()
    }

    fn bytes(&mut self, _: &F) -> Result<Vec<u8>> {
        not_here()
    }

    fn add_bytes(&mut self, _: Vec<u8>) -> Result<F> {
        not_here()
    }
}
