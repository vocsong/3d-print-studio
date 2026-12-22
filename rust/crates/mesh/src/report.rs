//! Facts about a mesh. These describe defects; they don't fix them.

use crate::Mesh;

type Point = [f64; 3];

#[derive(Debug, Clone, Copy, PartialEq)]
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
    ///
    /// Accurate to about one part in 10^14 of the space the mesh spans. That only shows when
    /// parts hundreds of metres across, some inside out, almost cancel each other.
    pub volume: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    pub fn size(&self) -> Point {
        std::array::from_fn(|axis| self.max[axis] - self.min[axis])
    }
}

fn wide(point: [f32; 3]) -> Point {
    point.map(f64::from)
}

fn minus(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn is_degenerate(corners: &[[f32; 3]; 3]) -> bool {
    let [a, b, c] = corners.map(wide);
    let normal = cross(minus(b, a), minus(c, a));
    dot(normal, normal).sqrt() <= 1e-12
}

/// One side of a triangle. Sides of neighbouring triangles have the same `low` and `high`.
struct Side {
    low: u32,
    high: u32,
    forward: bool,
    triangle: u32,
}

/// Groups triangles into pieces.
struct Pieces(Vec<u32>);

impl Pieces {
    fn root(&mut self, mut item: u32) -> u32 {
        while self.0[item as usize] != item {
            let parent = self.0[item as usize];
            self.0[item as usize] = self.0[parent as usize];
            item = self.0[item as usize];
        }
        item
    }

    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b) as usize] = a.min(b);
    }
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
        let mut sides = Vec::with_capacity(self.triangles().len() * 3);
        for (triangle, &[a, b, c]) in self.triangles().iter().enumerate() {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                sides.push(Side {
                    low: from.min(to),
                    high: from.max(to),
                    forward: from < to,
                    triangle: triangle as u32,
                });
            }
        }
        sides.sort_unstable_by_key(|side| (side.low, side.high));

        let mut pieces = Pieces((0..self.triangles().len() as u32).collect());
        let (mut boundary_edges, mut non_manifold_edges, mut winding_consistent) = (0, 0, true);
        for edge in sides.chunk_by(|a, b| (a.low, a.high) == (b.low, b.high)) {
            match edge {
                [_] => boundary_edges += 1,
                // Neighbours that face the same way cross their shared edge in opposite
                // directions. An edge from a corner to itself has no direction.
                [a, b] => winding_consistent &= a.forward != b.forward || a.low == a.high,
                _ => non_manifold_edges += 1,
            }
            for pair in edge.windows(2) {
                pieces.join(pair[0].triangle, pair[1].triangle);
            }
        }
        let degenerate = self.corners().filter(is_degenerate).count();
        let watertight = boundary_edges == 0 && non_manifold_edges == 0 && degenerate == 0;
        let volume = (watertight && winding_consistent)
            .then(|| self.signed_volume())
            .filter(|volume| *volume > 1e-12);
        Report {
            triangles: self.triangles().len(),
            vertices: self.vertices().len(),
            components: pieces
                .0
                .iter()
                .enumerate()
                .filter(|(i, root)| *i == **root as usize)
                .count(),
            degenerate,
            boundary_edges,
            non_manifold_edges,
            watertight,
            winding_consistent,
            volume,
        }
    }

    fn signed_volume(&self) -> f64 {
        // Measure from the middle: far from the origin, rounding would swamp the result.
        let count = self.vertices().len() as f64;
        let middle: Point = std::array::from_fn(|axis| {
            self.vertices()
                .iter()
                .map(|vertex| f64::from(vertex[axis]))
                .sum::<f64>()
                / count
        });
        let six_volumes: f64 = self
            .corners()
            .map(|corners| {
                let [a, b, c] = corners.map(|corner| minus(wide(corner), middle));
                dot(a, cross(b, c))
            })
            .sum();
        six_volumes / 6.0
    }
}
