//! Splitting a mesh into its separate pieces, and removing some of them.

use crate::{
    Bounds, MAX_OBJECTS, Mesh, MeshError, Transform,
    edges::{Pieces, edges, sides},
    report::{cross, dot, minus},
};
use std::{collections::HashSet, convert::Infallible};

type Point = [f64; 3];

struct Shell {
    bounds: Bounds,
    /// Negative for a hollow. Zero if it isn't closed.
    volume: f64,
}

impl Mesh {
    /// The triangles of each separate piece. Pieces are in the order of their first triangle,
    /// and triangles that share an edge are in the same piece.
    pub fn pieces(&self) -> Vec<Vec<u32>> {
        Pieces::new(&sides(self.triangles()), self.triangles().len()).groups()
    }

    /// Like [`Mesh::pieces`], but a sealed hollow stays with the piece around it. On its own it
    /// would be an inside-out part.
    pub fn bodies(&self) -> Vec<Vec<u32>> {
        let Ok(bodies) = self.bodies_while(&|| Ok::<_, Infallible>(()));
        bodies
    }

    /// Like [`Mesh::bodies`], but stops as soon as `check` fails. With thousands of hollows it
    /// can take a while.
    pub fn bodies_while<E>(&self, check: &dyn Fn() -> Result<(), E>) -> Result<Vec<Vec<u32>>, E> {
        check()?;
        let mut pieces = self.pieces();
        if pieces.len() == 1 {
            return Ok(pieces);
        }
        check()?;
        let shells: Vec<Shell> = pieces.iter().map(|piece| self.shell(piece)).collect();
        // Smallest first, because a hollow belongs to the smallest solid that it's inside of.
        let mut solids: Vec<usize> = (0..pieces.len())
            .filter(|solid| shells[*solid].volume > 0.0)
            .collect();
        solids.sort_by(|a, b| shells[*a].volume.total_cmp(&shells[*b].volume));
        let mut homes = Vec::new();
        for (hollow, shell) in shells.iter().enumerate() {
            if shell.volume >= 0.0 {
                continue;
            }
            check()?;
            let point = self.corners_of(pieces[hollow][0])[0];
            let home = solids.iter().find(|solid| {
                shells[**solid].bounds.contains(&shell.bounds)
                    && self.surrounds(&pieces[**solid], point)
            });
            homes.extend(home.map(|home| (hollow, *home)));
        }
        let mut grown = HashSet::new();
        for (hollow, home) in homes {
            let triangles = std::mem::take(&mut pieces[hollow]);
            pieces[home].extend(triangles);
            grown.insert(home);
        }
        for home in grown {
            pieces[home].sort_unstable();
        }
        pieces.retain(|piece| !piece.is_empty());
        pieces.sort_unstable_by_key(|piece| piece[0]);
        Ok(pieces)
    }

    fn corners_of(&self, triangle: u32) -> [Point; 3] {
        self.triangles()[triangle as usize].map(|corner| self.at(corner))
    }

    fn shell(&self, piece: &[u32]) -> Shell {
        let origin = self.corners_of(piece[0])[0];
        let triangles: Vec<_> = piece
            .iter()
            .map(|t| self.triangles()[*t as usize])
            .collect();
        let sides = sides(&triangles);
        let closed = edges(&sides).all(|edge| edge.len() == 2);
        let mut six_volumes = 0.0;
        for triangle in piece {
            let corners = self.corners_of(*triangle);
            let [a, b, c] = corners.map(|corner| minus(corner, origin));
            six_volumes += dot(a, cross(b, c));
        }
        Shell {
            bounds: self.placed_bounds_of(piece, &Transform::IDENTITY),
            // An open surface has no inside.
            volume: if closed { six_volumes / 6.0 } else { 0.0 },
        }
    }

    /// Whether a point is inside a closed piece. Adds up how much of the view each triangle takes
    /// up from there: everything if it's inside, nothing if it's outside.
    fn surrounds(&self, piece: &[u32], point: Point) -> bool {
        let mut seen = 0.0;
        for triangle in piece {
            let [a, b, c] = self
                .corners_of(*triangle)
                .map(|corner| minus(corner, point));
            let [x, y, z] = [a, b, c].map(|corner| dot(corner, corner).sqrt());
            let below = x * y * z + dot(a, b) * z + dot(b, c) * x + dot(c, a) * y;
            seen += 2.0 * dot(a, cross(b, c)).atan2(below);
        }
        seen > 2.0 * std::f64::consts::PI
    }

    /// A triangle at every edge that keeps the surface from being closed: where it ends, or where
    /// neighbours face different ways.
    pub fn unclosed(&self) -> Vec<u32> {
        let sides = sides(self.triangles());
        let loose = edges(&sides).filter(|edge| {
            // An edge from a corner to itself has no direction.
            let forward = edge.iter().filter(|side| side.forward).count();
            edge[0].low != edge[0].high && 2 * forward != edge.len()
        });
        loose.map(|edge| edge[0].triangle).collect()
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

    /// Only these triangles, in this order.
    pub fn only(&self, triangles: &[u32]) -> Result<Self, MeshError> {
        let triangles: Vec<_> = triangles
            .iter()
            .map(|&triangle| self.triangles()[triangle as usize])
            .collect();
        self.with_triangles(&triangles)
    }
}
