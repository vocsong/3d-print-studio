//! Which triangles touch, worked out from the edges they share.

/// One side of a triangle. Sides of neighbouring triangles have the same `low` and `high`.
pub(crate) struct Side {
    pub low: u32,
    pub high: u32,
    /// The triangle goes from `low` to `high`.
    pub forward: bool,
    pub triangle: u32,
}

impl Side {
    fn edge(&self) -> (u32, u32) {
        (self.low, self.high)
    }
}

/// Every side of every triangle. Sides on the same edge are next to each other.
pub(crate) fn sides(triangles: &[[u32; 3]]) -> Vec<Side> {
    let mut sides = Vec::with_capacity(triangles.len() * 3);
    for (triangle, &[a, b, c]) in triangles.iter().enumerate() {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            sides.push(Side {
                low: from.min(to),
                high: from.max(to),
                forward: from < to,
                triangle: triangle as u32,
            });
        }
    }
    sides.sort_unstable_by_key(|side| (side.edge(), side.triangle));
    sides
}

/// The sides on each edge.
pub(crate) fn edges(sides: &[Side]) -> impl Iterator<Item = &[Side]> {
    sides.chunk_by(|a, b| a.edge() == b.edge())
}

pub(crate) fn has_edge(sides: &[Side], a: u32, b: u32) -> bool {
    let edge = (a.min(b), a.max(b));
    sides.binary_search_by_key(&edge, Side::edge).is_ok()
}

/// Groups triangles into pieces. Triangles that share an edge are in the same piece.
pub(crate) struct Pieces(Vec<u32>);

impl Pieces {
    pub fn new(sides: &[Side], triangles: usize) -> Self {
        let mut pieces = Self((0..triangles as u32).collect());
        for edge in edges(sides) {
            for pair in edge.windows(2) {
                pieces.join(pair[0].triangle, pair[1].triangle);
            }
        }
        pieces
    }

    /// The first triangle of the piece this one is in.
    pub fn root(&mut self, mut item: u32) -> u32 {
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

    pub fn count(&self) -> usize {
        let roots = self.0.iter().enumerate();
        roots.filter(|(i, root)| *i == **root as usize).count()
    }

    /// The triangles of each piece, in order. Pieces are in the order of their first triangle.
    pub fn groups(mut self) -> Vec<Vec<u32>> {
        let mut position = vec![0; self.0.len()];
        let mut groups: Vec<Vec<u32>> = Vec::new();
        for triangle in 0..self.0.len() as u32 {
            let root = self.root(triangle);
            if root == triangle {
                position[root as usize] = groups.len();
                groups.push(Vec::new());
            }
            groups[position[root as usize]].push(triangle);
        }
        groups
    }
}
