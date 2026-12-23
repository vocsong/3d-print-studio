//! What the layers of a sliced plate have in them, and which of their lines have nothing below.

use crate::toolpath::{Layer, Segment, Toolpath};
use std::collections::BTreeMap;

/// A line is in the air if its middle is further than this from that of every line on the layer
/// below, in millimetres.
pub const AIR: f64 = 1.0;
/// Numbers in the file are rounded, so exactly that far doesn't count.
const REACH: f64 = AIR + 1e-5;
const CELL: f64 = 2.0;
/// The bed, with some room on each side.
const CELLS: usize = 132;
const FIRST: f64 = -4.0;

/// Lines that have nothing below them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Air {
    /// Positions in [`Layer::segments`], for each layer that has any.
    pub layers: BTreeMap<usize, Vec<usize>>,
    /// Layers that couldn't be compared, because the one below ends somewhere else.
    pub unclear: Vec<usize>,
}

impl Toolpath {
    /// Which layers have lines for this: the first and the last of each row of them, counted from 0.
    pub fn layers_with(&self, feature: &str) -> Vec<[usize; 2]> {
        let feature = self.features.iter().position(|known| known == feature);
        let Some(feature) = feature else {
            return Vec::new();
        };
        let mut found: Vec<[usize; 2]> = Vec::new();
        for (number, layer) in self.layers.iter().enumerate() {
            let printed = |segment: &Segment| {
                let kind = self.kind(segment);
                usize::from(kind.feature) == feature && kind.filament.is_some()
            };
            if !layer.segments.iter().any(printed) {
                continue;
            }
            match found.last_mut() {
                Some([_, last]) if *last + 1 == number => *last = number,
                _ => found.push([number; 2]),
            }
        }
        found
    }

    /// Compares every layer with the one below. Calls `check` for each, and stops if it fails.
    pub fn in_the_air<E>(&self, mut check: impl FnMut() -> Result<(), E>) -> Result<Air, E> {
        let mut found = Air::default();
        let mut below = Below::new();
        for (number, pair) in (1..).zip(self.layers.windows(2)) {
            check()?;
            let [lower, upper] = pair else { continue };
            if (upper.z - lower.z - upper.height).abs() > 0.005_01 {
                found.unclear.push(number);
                continue;
            }
            below.fill(self.printed(lower).map(|(_, segment)| flat(segment)));
            let lines = self.printed(upper);
            let lines = lines.filter(|(_, segment)| !below.reaches(flat(segment)));
            let lines: Vec<_> = lines.map(|(position, _)| position).collect();
            if !lines.is_empty() {
                found.layers.insert(number, lines);
            }
        }
        Ok(found)
    }

    fn printed<'a>(&'a self, layer: &'a Layer) -> impl Iterator<Item = (usize, &'a Segment)> {
        let segments = layer.segments.iter().enumerate();
        segments.filter(|(_, segment)| self.kind(segment).filament.is_some())
    }
}

/// A line seen from above.
type Flat = [[f64; 2]; 2];

fn flat(segment: &Segment) -> Flat {
    [segment.from, segment.to].map(|[x, y, _]| [f64::from(x), f64::from(y)])
}

/// The lines of one layer, by where they are.
struct Below {
    lines: Vec<Flat>,
    cells: Vec<Vec<u32>>,
    /// The cells that aren't empty.
    used: Vec<usize>,
}

impl Below {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            cells: vec![Vec::new(); CELLS * CELLS],
            used: Vec::new(),
        }
    }

    fn fill(&mut self, lines: impl Iterator<Item = Flat>) {
        for cell in self.used.drain(..) {
            self.cells[cell].clear();
        }
        self.lines.clear();
        self.lines.extend(lines);
        for (number, line) in (0..).zip(&self.lines) {
            for cell in cells(line, REACH) {
                if self.cells[cell].is_empty() {
                    self.used.push(cell);
                }
                self.cells[cell].push(number);
            }
        }
    }

    /// Whether any of them is close enough to this one.
    fn reaches(&self, line: Flat) -> bool {
        cells(&line, 0.0).any(|cell| {
            let near = |number: &u32| distance(&self.lines[*number as usize], &line) <= REACH;
            self.cells[cell].iter().any(near)
        })
    }
}

/// Every cell that's within `room` of a line, and perhaps a few more.
fn cells([from, to]: &Flat, room: f64) -> impl Iterator<Item = usize> + use<> {
    let cell = |at: f64| {
        let cell = ((at - FIRST) / CELL).floor();
        cell.clamp(0.0, (CELLS - 1) as f64) as usize
    };
    let [from, to] = [*from, *to];
    let rows = cell(from[1].min(to[1]) - room)..=cell(from[1].max(to[1]) + room);
    rows.flat_map(move |row| {
        // The piece of the line that's near this row.
        let low = FIRST + row as f64 * CELL - room;
        let high = low + CELL + 2.0 * room;
        let along = |y: f64| (y - from[1]) / (to[1] - from[1]);
        let (a, b) = if from[1] == to[1] {
            (0.0, 1.0)
        } else {
            (along(low).clamp(0.0, 1.0), along(high).clamp(0.0, 1.0))
        };
        let across = |share: f64| from[0] + (to[0] - from[0]) * share;
        let (a, b) = (across(a), across(b));
        // A little more, so that rounding never loses a cell.
        let columns = cell(a.min(b) - room - 1e-6)..=cell(a.max(b) + room + 1e-6);
        columns.map(move |column| row * CELLS + column)
    })
}

fn minus(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

/// How far two lines are apart at the closest.
fn distance(a: &Flat, b: &Flat) -> f64 {
    let sides = |line: &Flat, other: &Flat| {
        let along = minus(line[1], line[0]);
        other.map(|end| cross(along, minus(end, line[0])))
    };
    let ([p, q], [r, s]) = (sides(a, b), sides(b, a));
    if p * q < 0.0 && r * s < 0.0 {
        return 0.0;
    }
    let from_line = |line: &Flat, point: [f64; 2]| {
        let (along, away) = (minus(line[1], line[0]), minus(point, line[0]));
        let length = along[0] * along[0] + along[1] * along[1];
        let share = if length > 0.0 {
            ((along[0] * away[0] + along[1] * away[1]) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (away[0] - along[0] * share).hypot(away[1] - along[1] * share)
    };
    let ends = [(a, b[0]), (a, b[1]), (b, a[0]), (b, a[1])];
    let ends = ends.map(|(line, point)| from_line(line, point));
    ends.into_iter().fold(f64::INFINITY, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolpath::Kind;
    use std::convert::Infallible;

    /// Layers with these lines. The number is a position in the features: 0 travels.
    fn path(layers: &[(f64, &[(Flat, u8)])]) -> Toolpath {
        let kind = |feature: u8| Kind {
            feature,
            filament: (feature > 0).then_some(1),
            object: Some(8),
            width: 0.42,
            height: 0.2,
        };
        let layer = |(z, lines): &(f64, &[(Flat, u8)])| Layer {
            z: *z,
            height: 0.2,
            segments: lines
                .iter()
                .map(|([from, to], feature)| Segment {
                    from: [from[0] as f32, from[1] as f32, *z as f32],
                    to: [to[0] as f32, to[1] as f32, *z as f32],
                    kind: u32::from(*feature),
                })
                .collect(),
        };
        Toolpath {
            features: ["Travel", "Outer wall", "Bridge"].map(str::to_owned).into(),
            kinds: (0..3).map(kind).collect(),
            layers: layers.iter().map(layer).collect(),
            ..Toolpath::default()
        }
    }

    fn air(path: &Toolpath) -> Air {
        path.in_the_air(|| Ok::<_, Infallible>(())).unwrap()
    }

    /// Whether these lines have nothing below, on top of a layer with those.
    fn alone(lines: &[Flat], below: &[Flat]) -> Vec<usize> {
        let printed = |lines: &[Flat]| lines.iter().map(|line| (*line, 1)).collect::<Vec<_>>();
        let found = air(&path(&[(0.2, &printed(below)), (0.4, &printed(lines))]));
        assert!(found.unclear.is_empty());
        found.layers.get(&1).cloned().unwrap_or_default()
    }

    const WALL: Flat = [[10.0, 10.0], [20.0, 10.0]];
    const FAR: Flat = [[40.0, 40.0], [45.0, 40.0]];

    #[test]
    fn only_a_line_without_anything_below_is_in_the_air() {
        let support = [[30.0, 10.0], [30.0, 14.0]];
        let bridge = [[18.0, 12.0], [32.0, 12.0]];
        let aligned = [[19.0, 10.0], [11.0, 10.0]];
        // Both ends are far away, but it crosses the wall.
        let crossing = [[15.0, 7.0], [15.0, 13.0]];
        let lines = [aligned, bridge, FAR, crossing];
        assert_eq!(alone(&lines, &[WALL, support]), [2]);
        // Travelling leaves nothing behind, and doesn't need anything below.
        let travels = path(&[
            (0.2, &[(WALL, 1), (FAR, 0)]),
            (0.4, &[(FAR, 0), (FAR, 1), (WALL, 2)]),
        ]);
        assert_eq!(air(&travels).layers, BTreeMap::from([(1, vec![1])]));
    }

    #[test]
    fn it_is_about_a_millimetre() {
        let above = |y: f64| [[11.0, y], [19.0, y]];
        for (y, in_the_air) in [(11.0, false), (10.9, false), (11.01, true), (12.0, true)] {
            assert_eq!(!alone(&[above(y)], &[WALL]).is_empty(), in_the_air, "{y}");
        }
        // Past the end of the wall it's further.
        assert_eq!(alone(&[[[20.8, 10.8], [22.0, 12.0]]], &[WALL]), [0]);
        assert_eq!(alone(&[[[20.6, 10.6], [22.0, 12.0]]], &[WALL]), [0; 0]);
        // Up to the edges of the bed.
        let corner = [[255.9, 256.0], [256.005, 256.005]];
        let near = [[255.2, 256.0], [255.0, 255.0]];
        let edge = [[-0.005, -0.005], [0.0, 3.0]];
        assert_eq!(alone(&[near, edge, FAR], &[corner, edge]), [2]);
    }

    #[test]
    fn layers_that_do_not_follow_each_other_are_not_compared() {
        let lines: &[(Flat, u8)] = &[(FAR, 1)];
        let gap = path(&[(0.2, &[(WALL, 1)]), (0.6, lines), (0.8, &[(WALL, 1)])]);
        let found = air(&gap);
        assert_eq!(found.unclear, [1]);
        assert_eq!(found.layers, BTreeMap::from([(2, vec![0])]));
        let mut asked = 0;
        let stopped = gap.in_the_air(|| {
            asked += 1;
            if asked < 2 { Ok(()) } else { Err("enough") }
        });
        assert_eq!((stopped, asked), (Err("enough"), 2));
    }

    #[test]
    fn it_finds_what_comparing_every_pair_finds() {
        let mut state = 4567u32;
        let mut random = |most: f64| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state) / 4_294_967_296.0 * most
        };
        let (mut found, mut all) = (0, 0);
        for round in 0..60 {
            // Long and short ones, some of them level or upright.
            let mut lines = |count: usize| -> Vec<Flat> {
                let mut line = || {
                    let from = [random(256.0), random(256.0)];
                    let size = if random(1.0) < 0.2 { 200.0 } else { 6.0 };
                    let mut to = [
                        from[0] + random(size) - size / 2.0,
                        from[1] + random(size) - size / 2.0,
                    ];
                    match random(6.0) as u32 {
                        0 => to[0] = from[0],
                        1 => to[1] = from[1],
                        _ => {}
                    }
                    [from, to.map(|part| part.clamp(0.0, 256.0))]
                };
                (0..count).map(|_| line()).collect()
            };
            let (below, above) = (lines(20 + round * 4), lines(150));
            // As they come out of the file.
            let rounded = |line: &Flat| line.map(|end| end.map(|part| f64::from(part as f32)));
            let expected = above.iter().enumerate().filter(|(_, line)| {
                let line = rounded(line);
                below
                    .iter()
                    .all(|other| distance(&rounded(other), &line) > REACH)
            });
            let expected: Vec<_> = expected.map(|(position, _)| position).collect();
            assert_eq!(alone(&above, &below), expected);
            found += expected.len();
            all += above.len();
        }
        assert!(found > 500 && found < all - 500, "{found} of {all}");
    }

    #[test]
    fn layers_are_listed_by_what_they_have() {
        let (wall, bridge): (&[_], &[_]) = (&[(WALL, 1)], &[(WALL, 1), (FAR, 2)]);
        let all = [wall, bridge, bridge, wall, bridge];
        let layers: Vec<_> = (1..)
            .zip(all)
            .map(|(n, lines)| (f64::from(n) * 0.2, lines))
            .collect();
        let path = path(&layers);
        assert_eq!(path.layers_with("Bridge"), [[1, 2], [4, 4]]);
        assert_eq!(path.layers_with("Outer wall"), [[0, 4]]);
        assert!(path.layers_with("Ironing").is_empty());
    }
}
