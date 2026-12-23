//! Facts about a mesh. These describe defects; they don't fix them.

use crate::{
    Mesh,
    edges::{Pieces, edges, sides},
};

use serde::{Deserialize, Serialize};

type Point = [f64; 3];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub triangles: usize,
    pub vertices: usize,
    /// Separate pieces, counting triangles that share an edge as joined.
    pub components: usize,
    /// Triangles with no area.
    pub degenerate: usize,
    /// Edges with a triangle on one side only.
    pub boundary_edges: usize,
    /// Edges shared by more than two triangles.
    pub non_manifold_edges: usize,
    /// Every edge has exactly two triangles, and none has zero area.
    pub watertight: bool,
    /// Neighbouring triangles agree about which side is the outside.
    pub winding_consistent: bool,
    /// Only known for a closed mesh that faces outward.
    pub volume: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    /// The smallest box around both.
    pub fn with(&self, other: &Self) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis].min(other.min[axis])),
            max: std::array::from_fn(|axis| self.max[axis].max(other.max[axis])),
        }
    }

    pub(crate) fn contains(&self, other: &Self) -> bool {
        (0..3).all(|axis| self.min[axis] <= other.min[axis] && self.max[axis] >= other.max[axis])
    }

    pub fn size(&self) -> Point {
        std::array::from_fn(|axis| self.max[axis] - self.min[axis])
    }
}

pub(crate) fn wide(point: [f32; 3]) -> Point {
    point.map(f64::from)
}

pub(crate) fn minus(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

pub(crate) fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Twice the triangle's area, along the direction it faces.
fn area_vector(corners: &[[f32; 3]; 3]) -> Point {
    let [a, b, c] = corners.map(wide);
    cross(minus(b, a), minus(c, a))
}

pub(crate) fn is_degenerate(corners: &[[f32; 3]; 3]) -> bool {
    let normal = area_vector(corners);
    dot(normal, normal).sqrt() <= 1e-12
}

/// The direction the triangle faces, with length 1, or zero if it has no area.
pub(crate) fn normal(corners: &[[f32; 3]; 3]) -> Point {
    if is_degenerate(corners) {
        return [0.0; 3];
    }
    let normal = area_vector(corners);
    let length = dot(normal, normal).sqrt();
    normal.map(|value| value / length)
}

impl Mesh {
    pub fn bounds(&self) -> Bounds {
        let mut bounds = Bounds {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        };
        for vertex in self.vertices() {
            for (axis, value) in wide(*vertex).into_iter().enumerate() {
                bounds.min[axis] = bounds.min[axis].min(value);
                bounds.max[axis] = bounds.max[axis].max(value);
            }
        }
        bounds
    }

    pub fn report(&self) -> Report {
        let sides = sides(self.triangles());
        let mut pieces = Pieces::new(&sides, self.triangles().len());
        let (mut boundary_edges, mut non_manifold_edges, mut winding_consistent) = (0, 0, true);
        for edge in edges(&sides) {
            match edge {
                [_] => boundary_edges += 1,
                // Neighbours that face the same way cross their shared edge in opposite
                // directions. An edge from a corner to itself has no direction.
                [a, b] => winding_consistent &= a.forward != b.forward || a.low == a.high,
                _ => non_manifold_edges += 1,
            }
        }
        let degenerate = self.corners().filter(is_degenerate).count();
        let watertight = boundary_edges == 0 && non_manifold_edges == 0 && degenerate == 0;
        let volume = (watertight && winding_consistent)
            .then(|| self.signed_volume(self.triangles(), &mut pieces))
            .filter(|volume| *volume > 1e-12);
        Report {
            triangles: self.triangles().len(),
            vertices: self.vertices().len(),
            components: pieces.count(),
            degenerate,
            boundary_edges,
            non_manifold_edges,
            watertight,
            winding_consistent,
            volume,
        }
    }

    /// Adds up the pieces, each measured from one of its own corners. Measuring from any shared
    /// point would lose digits to rounding when small pieces are far apart.
    pub(crate) fn signed_volume(&self, triangles: &[[u32; 3]], pieces: &mut Pieces) -> f64 {
        let mut six_volumes = vec![0.0; triangles.len()];
        let at = |corner: u32| wide(self.vertices()[corner as usize]);
        for (triangle, corners) in triangles.iter().enumerate() {
            let piece = pieces.root(triangle as u32) as usize;
            let origin = at(triangles[piece][0]);
            let [a, b, c] = corners.map(|corner| minus(at(corner), origin));
            six_volumes[piece] += dot(a, cross(b, c));
        }
        six_volumes.iter().sum::<f64>() / 6.0
    }
}
