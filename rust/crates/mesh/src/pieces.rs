//! Splitting a mesh into its separate pieces, and removing some of them.

use crate::{
    MAX_OBJECTS, Mesh, MeshError,
    edges::{Pieces, sides},
};
use std::collections::HashSet;

impl Mesh {
    /// The triangles of each separate piece. Pieces are in the order of their first triangle,
    /// and triangles that share an edge are in the same piece.
    pub fn pieces(&self) -> Vec<Vec<u32>> {
        Pieces::new(&sides(self.triangles()), self.triangles().len()).groups()
    }

    /// One mesh for each piece.
    pub fn split_pieces(&self) -> Result<Vec<Self>, MeshError> {
        let pieces = self.pieces();
        match pieces.len() {
            1 => Err(MeshError::Edit("the model is all one piece")),
            2..=MAX_OBJECTS => pieces.iter().map(|piece| self.only(piece)).collect(),
            _ => Err(MeshError::Edit("the model has more than 128 pieces")),
        }
    }

    /// The mesh without the pieces at these positions in [`Mesh::pieces`].
    pub fn without_pieces(&self, removed: &[usize]) -> Result<Self, MeshError> {
        let chosen: HashSet<_> = removed.iter().copied().collect();
        if !(1..=MAX_OBJECTS).contains(&removed.len()) || chosen.len() < removed.len() {
            return Err(MeshError::Edit("it needs 1 to 128 different pieces"));
        }
        let pieces = self.pieces();
        if removed.iter().any(|&piece| piece >= pieces.len()) {
            return Err(MeshError::Edit("one of the pieces doesn't exist"));
        }
        let mut kept: Vec<u32> = pieces
            .into_iter()
            .enumerate()
            .filter(|(position, _)| !chosen.contains(position))
            .flat_map(|(_, piece)| piece)
            .collect();
        if kept.is_empty() {
            return Err(MeshError::Edit("nothing would be left"));
        }
        // Triangles keep their order.
        kept.sort_unstable();
        self.only(&kept)
    }

    fn only(&self, triangles: &[u32]) -> Result<Self, MeshError> {
        let triangles: Vec<_> = triangles
            .iter()
            .map(|&triangle| self.triangles()[triangle as usize])
            .collect();
        self.with_triangles(&triangles)
    }
}
