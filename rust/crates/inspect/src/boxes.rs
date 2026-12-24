//! Finds boxes that overlap, without comparing each with every other.

use std::{
    num::NonZeroU32,
    ops::{ControlFlow, Range},
};

type Point = [f64; 3];

/// Boxes at the ends of the tree, at most.
const LEAF: usize = 4;

/// With short numbers, because there are millions of them. They're rounded outwards, so nothing is
/// ever missed.
#[derive(Clone, Copy)]
struct Extent {
    low: [f32; 3],
    high: [f32; 3],
}

fn down(value: f64) -> f32 {
    let short = value as f32;
    if f64::from(short) > value {
        short.next_down()
    } else {
        short
    }
}

fn up(value: f64) -> f32 {
    -down(-value)
}

impl Extent {
    fn new(low: Point, high: Point) -> Self {
        Self {
            low: low.map(down),
            high: high.map(up),
        }
    }

    fn around(all: &[Self]) -> Self {
        let mut around = all[0];
        for one in all {
            for axis in 0..3 {
                around.low[axis] = around.low[axis].min(one.low[axis]);
                around.high[axis] = around.high[axis].max(one.high[axis]);
            }
        }
        around
    }

    /// Whether they're no further apart than `room` along any axis. Without room they still meet
    /// if they only touch.
    fn meets(&self, other: &Self, room: f32) -> bool {
        (0..3).all(|axis| {
            self.low[axis] <= other.high[axis] + room && other.low[axis] <= self.high[axis] + room
        })
    }
}

struct Node {
    extent: Extent,
    start: u32,
    end: u32,
    /// The second half. The first half comes right after this one. `None` at the ends.
    second: Option<NonZeroU32>,
}

impl Node {
    fn items(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    fn halves(&self, own: usize) -> Option<[usize; 2]> {
        self.second.map(|second| [own + 1, second.get() as usize])
    }
}

/// Room for rounding the room.
fn roomy(room: f64) -> f32 {
    if room > 0.0 { up(room * 1.01) } else { 0.0 }
}

/// The boxes around some triangles.
pub struct Boxes {
    nodes: Vec<Node>,
    extents: Vec<Extent>,
    numbers: Vec<u32>,
}

impl Boxes {
    pub fn new(triangles: &[[Point; 3]]) -> Self {
        let extent = |triangle: &[Point; 3]| {
            let bound = |pick: fn(f64, f64) -> f64| {
                [0, 1, 2].map(|axis| triangle.iter().map(|p| p[axis]).reduce(pick).unwrap_or(0.0))
            };
            Extent::new(bound(f64::min), bound(f64::max))
        };
        let mut all: Vec<_> = triangles.iter().map(extent).zip(0..).collect();
        let mut nodes = Vec::new();
        if !all.is_empty() {
            divide(&mut all, 0, &mut nodes);
        }
        let (extents, numbers) = all.into_iter().unzip();
        Self {
            nodes,
            extents,
            numbers,
        }
    }

    /// Calls `visit` with the numbers of every two triangles whose boxes meet, or are no further
    /// apart than `room`.
    pub fn pairs<B>(
        &self,
        room: f64,
        visit: &mut impl FnMut(u32, u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        if self.nodes.is_empty() {
            return ControlFlow::Continue(());
        }
        let room = roomy(room);
        let mut within = vec![0];
        while let Some(node) = within.pop() {
            let found = &self.nodes[node];
            if let Some([first, second]) = found.halves(node) {
                self.between(first, self, second, room, visit)?;
                within.extend([first, second]);
                continue;
            }
            for one in found.items() {
                for other in one + 1..found.items().end {
                    if self.extents[one].meets(&self.extents[other], room) {
                        visit(self.numbers[one], self.numbers[other])?;
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Calls `visit` with the numbers of the triangles whose boxes meet this one.
    pub fn meeting<B>(
        &self,
        low: Point,
        high: Point,
        visit: &mut impl FnMut(u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let wanted = Extent::new(low, high);
        let mut waiting: Vec<usize> = (0..self.nodes.len().min(1)).collect();
        while let Some(node) = waiting.pop() {
            let found = &self.nodes[node];
            if !found.extent.meets(&wanted, 0.0) {
                continue;
            }
            if let Some(halves) = found.halves(node) {
                waiting.extend(halves);
                continue;
            }
            for one in found.items() {
                if self.extents[one].meets(&wanted, 0.0) {
                    visit(self.numbers[one])?;
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// The same for one triangle from here and one from `other`.
    pub fn pairs_with<B>(
        &self,
        other: &Self,
        room: f64,
        visit: &mut impl FnMut(u32, u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        if self.nodes.is_empty() || other.nodes.is_empty() {
            return ControlFlow::Continue(());
        }
        self.between(0, other, 0, roomy(room), visit)
    }

    fn between<B>(
        &self,
        node: usize,
        other: &Self,
        other_node: usize,
        room: f32,
        visit: &mut impl FnMut(u32, u32) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let mut waiting = vec![(node, other_node)];
        while let Some((node, other_node)) = waiting.pop() {
            let (a, b) = (&self.nodes[node], &other.nodes[other_node]);
            if !a.extent.meets(&b.extent, room) {
                continue;
            }
            let larger = a.items().len() >= b.items().len();
            match (a.halves(node), b.halves(other_node)) {
                (None, None) => {
                    for one in a.items() {
                        for two in b.items() {
                            if self.extents[one].meets(&other.extents[two], room) {
                                visit(self.numbers[one], other.numbers[two])?;
                            }
                        }
                    }
                }
                // The larger one is divided first.
                (Some(halves), second) if second.is_none() || larger => {
                    waiting.extend(halves.map(|half| (half, other_node)));
                }
                (_, Some(halves)) => waiting.extend(halves.map(|half| (node, half))),
                (Some(_), None) => {}
            }
        }
        ControlFlow::Continue(())
    }
}

fn divide(all: &mut [(Extent, u32)], start: usize, nodes: &mut Vec<Node>) {
    let around: Vec<_> = all.iter().map(|(extent, _)| *extent).collect();
    let extent = Extent::around(&around);
    let own = nodes.len();
    nodes.push(Node {
        extent,
        start: start as u32,
        end: (start + all.len()) as u32,
        second: None,
    });
    if all.len() <= LEAF {
        return;
    }
    let size = |axis: &usize| extent.high[*axis] - extent.low[*axis];
    let axis = (0..3)
        .max_by(|a, b| size(a).total_cmp(&size(b)))
        .unwrap_or(0);
    let half = all.len() / 2;
    let middle = |(extent, number): &(Extent, u32)| (extent.low[axis] + extent.high[axis], *number);
    all.select_nth_unstable_by(half, |a, b| {
        let (a, b) = (middle(a), middle(b));
        a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
    });
    let (first, second) = all.split_at_mut(half);
    divide(first, start, nodes);
    nodes[own].second = NonZeroU32::new(nodes.len() as u32);
    divide(second, start + half, nodes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn it_finds_the_same_pairs_as_comparing_all() {
        let mut state = 5u64;
        let mut number = |limit: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % limit) as f64
        };
        let mut triangles = |count: usize, spread: u64| -> Vec<[Point; 3]> {
            let one = |()| {
                let at = [number(spread), number(spread), number(spread)];
                [(); 3].map(|()| at.map(|place| place + number(3)))
            };
            vec![(); count].into_iter().map(one).collect()
        };
        for (count, spread, room) in [
            (0, 5, 0.0),
            (1, 5, 1.0),
            (5, 3, 0.0),
            (300, 12, 0.0),
            (300, 40, 1.5),
            (900, 40, 0.0),
        ] {
            let (a, b) = (triangles(count, spread), triangles(count / 2 + 1, spread));
            let (tree, other) = (Boxes::new(&a), Boxes::new(&b));
            let meet = |a: &[Point; 3], b: &[Point; 3]| {
                (0..3).all(|axis| {
                    let bound = |t: &[Point; 3], pick: fn(f64, f64) -> f64| {
                        t.iter().map(|p| p[axis]).reduce(pick).unwrap()
                    };
                    bound(a, f64::min) <= bound(b, f64::max) + room
                        && bound(b, f64::min) <= bound(a, f64::max) + room
                })
            };
            let mut expected = BTreeSet::new();
            for i in 0..a.len() {
                for j in i + 1..a.len() {
                    if meet(&a[i], &a[j]) {
                        expected.insert((i as u32, j as u32));
                    }
                }
            }
            let mut found = Vec::new();
            let _ = tree.pairs(room, &mut |x, y| -> ControlFlow<()> {
                found.push((x.min(y), x.max(y)));
                ControlFlow::Continue(())
            });
            assert_eq!(found.len(), expected.len(), "none comes twice");
            assert_eq!(found.into_iter().collect::<BTreeSet<_>>(), expected);

            let mut expected = BTreeSet::new();
            for (i, a) in (0..).zip(&a) {
                expected.extend(
                    (0..)
                        .zip(&b)
                        .filter(|(_, b)| meet(a, b))
                        .map(|(j, _)| (i, j)),
                );
            }
            let mut found = Vec::new();
            let _ = tree.pairs_with(&other, room, &mut |x, y| -> ControlFlow<()> {
                found.push((x, y));
                ControlFlow::Continue(())
            });
            assert_eq!(found.len(), expected.len());
            assert_eq!(found.into_iter().collect::<BTreeSet<_>>(), expected);
        }
    }
}
