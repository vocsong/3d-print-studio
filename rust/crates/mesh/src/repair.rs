//! Limited repairs. They tidy up small defects; they don't rebuild a badly broken mesh.

use crate::{
    Mesh, MeshError,
    edges::{Pieces, Side, edges, has_edge, sides},
    report::{cross, dot, is_degenerate, minus, wide},
};
use std::collections::{HashMap, HashSet, VecDeque};

/// Where more open edges than this meet, it's unclear which hole they belong to.
const MAX_OPEN_EDGES_AT_CORNER: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repair {
    /// Make neighbouring triangles agree about which side is the outside. A closed mesh that
    /// is inside out is turned around.
    pub fix_normals: bool,
    /// Fill holes with three or four sides.
    pub fill_small_holes: bool,
    /// Remove pieces with fewer triangles than this, from 1 to 1,000. 1 removes nothing.
    pub smallest_piece: usize,
}

impl Default for Repair {
    fn default() -> Self {
        Self {
            fix_normals: true,
            fill_small_holes: false,
            smallest_piece: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Repaired {
    pub mesh: Mesh,
    /// The old triangle behind each of the first ones, and whether it was turned around. Added
    /// triangles come after them.
    pub kept: Vec<(u32, bool)>,
    pub removed: usize,
    pub added: usize,
}

impl Mesh {
    /// Removes triangles with no area and repeated triangles, then does what `options` asks.
    pub fn repair(&self, options: Repair) -> Result<Repaired, MeshError> {
        if !(1..=1000).contains(&options.smallest_piece) {
            return Err(MeshError::Edit(
                "the smallest piece to keep must have 1 to 1,000 triangles",
            ));
        }
        let mut seen = HashSet::new();
        let mut kept: Vec<u32> = Vec::new();
        for (number, (triangle, corners)) in self.triangles().iter().zip(self.corners()).enumerate()
        {
            let mut key = *triangle;
            key.sort_unstable();
            if !is_degenerate(&corners) && seen.insert(key) {
                kept.push(number as u32);
            }
        }
        let old = |number: &u32| self.triangles()[*number as usize];
        if options.smallest_piece > 1 {
            let triangles: Vec<_> = kept.iter().map(old).collect();
            let large = large_pieces(&triangles, options.smallest_piece);
            kept = large.into_iter().map(|n| kept[n as usize]).collect();
            if kept.is_empty() {
                return Err(MeshError::Edit("every piece is small enough to be removed"));
            }
        }
        let mut triangles: Vec<_> = kept.iter().map(old).collect();
        let removed = self.triangles().len() - triangles.len();

        if options.fix_normals {
            self.fix_normals(&mut triangles);
        }
        let mut added = 0;
        if options.fill_small_holes {
            let patches = self.patches(&triangles);
            added = patches.len();
            triangles.extend(patches);
            // Closing a hole can show that the mesh is inside out.
            if added > 0 && options.fix_normals {
                self.fix_normals(&mut triangles);
            }
        }
        let turned = |(number, triangle): (u32, &[u32; 3])| (number, old(&number) != *triangle);
        Ok(Repaired {
            mesh: self.with_triangles(&triangles)?,
            kept: kept.into_iter().zip(&triangles).map(turned).collect(),
            removed,
            added,
        })
    }

    fn fix_normals(&self, triangles: &mut [[u32; 3]]) {
        agree(triangles);
        let sides = sides(triangles);
        let closed = edges(&sides).all(|edge| edge.len() == 2);
        if closed && self.signed_volume(triangles, &mut Pieces::new(&sides, triangles.len())) < 0.0
        {
            triangles.iter_mut().for_each(|triangle| triangle.reverse());
        }
    }

    /// The triangles that fill every hole with three or four sides.
    fn patches(&self, triangles: &[[u32; 3]]) -> Vec<[u32; 3]> {
        let sides = sides(triangles);
        let mut holes = OpenEdges::new(&sides, triangles.len());
        let mut patches = Vec::new();
        // A new triangle mustn't reuse an edge that already has two.
        let mut diagonals = HashSet::new();
        for size in [3, 4] {
            for edge in 0..holes.edges.len() {
                let Some(hole) = holes.starting_at(edge, size) else {
                    continue;
                };
                let corners: Vec<_> = holes.corners(&hole);
                let patch = match corners[..] {
                    [a, b, c] => self.usable([a, b, c]).then(|| vec![[a, b, c]]),
                    [a, b, c, d] => self.fill_four([a, b, c, d], |a, b| {
                        !has_edge(&sides, a, b) && diagonals.insert((a.min(b), a.max(b)))
                    }),
                    _ => None,
                };
                if let Some(patch) = patch {
                    patches.extend(patch);
                    holes.close(&hole);
                }
            }
        }
        patches
    }

    pub(crate) fn at(&self, corner: u32) -> [f64; 3] {
        wide(self.vertices()[corner as usize])
    }

    fn usable(&self, triangle: [u32; 3]) -> bool {
        !is_degenerate(&triangle.map(|corner| self.vertices()[corner as usize]))
    }

    /// Two triangles that fill a four-sided hole. Splits it whichever way makes the patch
    /// flatter, or along the shorter diagonal if both are equally flat.
    fn fill_four(
        &self,
        [a, b, c, d]: [u32; 4],
        mut free: impl FnMut(u32, u32) -> bool,
    ) -> Option<Vec<[u32; 3]>> {
        let normal = |[a, b, c]: [u32; 3]| {
            let normal = cross(minus(self.at(b), self.at(a)), minus(self.at(c), self.at(a)));
            let length = dot(normal, normal).sqrt();
            normal.map(|value| value / length)
        };
        let mut choices: Vec<_> = [
            ((a, c), [[a, b, c], [c, d, a]]),
            ((b, d), [[b, c, d], [d, a, b]]),
        ]
        .into_iter()
        .filter(|(_, patch)| patch.iter().all(|triangle| self.usable(*triangle)))
        .map(|(diagonal, patch)| {
            let along = minus(self.at(diagonal.1), self.at(diagonal.0));
            let flatness = dot(normal(patch[0]), normal(patch[1]));
            (flatness, dot(along, along), diagonal, patch)
        })
        .collect();
        if let [first, second] = &choices[..] {
            let better = if (first.0 - second.0).abs() > 1e-9 {
                second.0 > first.0
            } else {
                second.1 < first.1
            };
            if better {
                choices.swap(0, 1);
            }
        }
        choices
            .into_iter()
            .find(|(_, _, (from, to), _)| free(*from, *to))
            .map(|(_, _, _, patch)| patch.to_vec())
    }
}

/// The triangles in pieces of at least this many.
fn large_pieces(triangles: &[[u32; 3]], smallest: usize) -> Vec<u32> {
    let mut kept: Vec<u32> = Pieces::new(&sides(triangles), triangles.len())
        .groups()
        .into_iter()
        .filter(|piece| piece.len() >= smallest)
        .flatten()
        .collect();
    kept.sort_unstable();
    kept
}

/// Turns triangles around until neighbours agree about which side is the outside. In each piece
/// the majority decides. Edges with more than two triangles are left out, because there's no
/// right answer for them.
fn agree(triangles: &mut [[u32; 3]]) {
    // Each triangle's neighbours, and whether the two disagree.
    let mut neighbours = vec![[None; 3]; triangles.len()];
    let mut add = |from: &Side, to: &Side| {
        let slots = &mut neighbours[from.triangle as usize];
        let slot = slots.iter_mut().find(|slot| slot.is_none());
        *slot.expect("a triangle has three sides") =
            Some((to.triangle, from.forward == to.forward));
    };
    let sides = sides(triangles);
    for edge in edges(&sides) {
        if let [a, b] = edge {
            add(a, b);
            add(b, a);
        }
    }

    let mut turned: Vec<Option<bool>> = vec![None; triangles.len()];
    for first in 0..triangles.len() {
        if turned[first].is_some() {
            continue;
        }
        turned[first] = Some(false);
        let mut waiting = VecDeque::from([first]);
        let mut piece = Vec::new();
        while let Some(triangle) = waiting.pop_front() {
            piece.push(triangle);
            let this = turned[triangle] == Some(true);
            for (other, disagrees) in neighbours[triangle].into_iter().flatten() {
                let other = other as usize;
                if turned[other].is_none() {
                    turned[other] = Some(this != disagrees);
                    waiting.push_back(other);
                }
            }
        }
        let minority = piece.iter().filter(|&&t| turned[t] == Some(true)).count();
        let turn = minority * 2 <= piece.len();
        for triangle in piece {
            if turned[triangle] == Some(turn) {
                triangles[triangle].reverse();
            }
        }
    }
}

/// An edge with a triangle on one side only, in that triangle's direction.
struct OpenEdge {
    from: u32,
    to: u32,
    closed: bool,
}

struct OpenEdges {
    edges: Vec<OpenEdge>,
    at_corner: HashMap<u32, Vec<usize>>,
}

impl OpenEdges {
    fn new(sides: &[Side], triangles: usize) -> Self {
        let mut size = vec![0; triangles];
        let mut pieces = Pieces::new(sides, triangles);
        for triangle in 0..triangles as u32 {
            size[pieces.root(triangle) as usize] += 1;
        }
        let edges: Vec<_> = edges(sides)
            .filter_map(|edge| match edge {
                // The outline of one or two loose triangles isn't a hole.
                [side] if size[pieces.root(side.triangle) as usize] > 2 => Some(side),
                _ => None,
            })
            .map(|side| {
                let (from, to) = if side.forward {
                    (side.low, side.high)
                } else {
                    (side.high, side.low)
                };
                OpenEdge {
                    from,
                    to,
                    closed: false,
                }
            })
            .collect();
        let mut at_corner: HashMap<u32, Vec<usize>> = HashMap::new();
        for (position, edge) in edges.iter().enumerate() {
            at_corner.entry(edge.from).or_default().push(position);
            at_corner.entry(edge.to).or_default().push(position);
        }
        at_corner.retain(|_, edges| edges.len() <= MAX_OPEN_EDGES_AT_CORNER);
        Self { edges, at_corner }
    }

    /// Open edges that make a loop of this many sides, starting with this one.
    fn starting_at(&self, edge: usize, size: usize) -> Option<Vec<usize>> {
        let OpenEdge { from, to, closed } = self.edges[edge];
        // Following the loop checks every corner except the one it starts from.
        if closed || !self.at_corner.contains_key(&from) {
            return None;
        }
        let mut corners = vec![from, to];
        let mut path = vec![edge];
        self.follow(&mut corners, &mut path, size).then_some(path)
    }

    fn follow(&self, corners: &mut Vec<u32>, path: &mut Vec<usize>, size: usize) -> bool {
        let here = corners[corners.len() - 1];
        for &next in self.at_corner.get(&here).into_iter().flatten() {
            let edge = &self.edges[next];
            let there = if edge.from == here {
                edge.to
            } else {
                edge.from
            };
            let last = path.len() + 1 == size;
            if edge.closed || path.contains(&next) || (last && there != corners[0]) {
                continue;
            }
            path.push(next);
            if last {
                return true;
            }
            if !corners.contains(&there) {
                corners.push(there);
                if self.follow(corners, path, size) {
                    return true;
                }
                corners.pop();
            }
            path.pop();
        }
        false
    }

    /// The hole's corners, in the direction a patch needs to face the same way as the
    /// triangles around it.
    fn corners(&self, hole: &[usize]) -> Vec<u32> {
        let mut here = self.edges[hole[0]].from;
        let mut same_direction = 0;
        let mut corners = Vec::with_capacity(hole.len());
        for &edge in hole {
            let edge = &self.edges[edge];
            corners.push(here);
            same_direction += usize::from(edge.from == here);
            here = if edge.from == here {
                edge.to
            } else {
                edge.from
            };
        }
        // Neighbours cross their shared edge in opposite directions.
        if same_direction * 2 >= hole.len() {
            corners.reverse();
        }
        corners
    }

    fn close(&mut self, hole: &[usize]) {
        for &edge in hole {
            self.edges[edge].closed = true;
        }
    }
}
