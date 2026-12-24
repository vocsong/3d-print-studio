//! Places where a surface goes through itself, lies on itself or touches itself, and where two
//! parts do that to each other.

use crate::{
    boxes::Boxes,
    distance::{depth, gap, only_meet_at},
    groups::Groups,
    relation::{Relation, Triangle, relation},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    ops::ControlFlow,
};
use studio_mesh::{Mesh, Transform};

/// As many of each kind are listed. That's plenty to see where the trouble is.
pub const MAX_FOUND: usize = 1000;
/// It stops looking after this many. A model that has everything twice could take forever.
const PLENTY: usize = 200_000;
/// How many pairs it looks at before it asks again whether to go on.
const PATIENCE: usize = 4096;

/// What's closer than this, in millimetres, touches, and what goes no deeper into each other than
/// this does too. Files round their numbers, and turning a part does as well, so neighbours seldom
/// fit exactly.
pub const NEAR: f64 = 0.01;

/// Two triangles, by their numbers.
pub type Pair = [u32; 2];

/// What's wrong with one mesh, or between two. The lists are in order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trouble {
    /// They go through each other, deeper than [`NEAR`].
    pub crossing: Vec<Pair>,
    /// They lie on each other.
    pub doubled: Vec<Pair>,
    /// They touch, but aren't connected there. Slicers may or may not join them.
    pub touching: Vec<Pair>,
    /// There are more than are listed.
    pub more: bool,
}

impl Trouble {
    pub fn is_empty(&self) -> bool {
        self.crossing.is_empty() && self.doubled.is_empty() && self.touching.is_empty()
    }

    /// All of them, whatever is wrong.
    pub fn pairs(&self) -> impl Iterator<Item = &Pair> {
        let lists = [&self.crossing, &self.doubled, &self.touching];
        lists.into_iter().flatten()
    }

    fn sorted(mut self) -> Self {
        for list in [&mut self.crossing, &mut self.doubled, &mut self.touching] {
            list.sort_unstable();
        }
        self
    }
}

/// What two triangles do to each other, from the worst on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Crossing,
    Doubled,
    Touching,
}

/// One place where a mesh is in its own way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The worst that happens there.
    pub kind: Kind,
    pub pairs: Vec<Pair>,
}

impl Trouble {
    /// The separate places in a mesh. Where two shapes go through each other, dozens of pairs
    /// follow one line, and a few more touch right next to it. All that is one place.
    pub fn places(&self, mesh: &Mesh) -> Vec<Place> {
        let lists = [
            (Kind::Crossing, &self.crossing),
            (Kind::Doubled, &self.doubled),
            (Kind::Touching, &self.touching),
        ];
        let all = lists
            .iter()
            .flat_map(|(kind, pairs)| pairs.iter().map(|pair| (*kind, *pair)));
        let all: Vec<_> = all.collect();
        // Pairs are next to each other if both of their triangles are.
        let mut groups = Groups::new(all.len());
        let mut known: HashMap<(u32, u32), usize> = HashMap::new();
        for (position, (_, pair)) in all.iter().enumerate() {
            let [one, other] = pair.map(|triangle| mesh.triangles()[triangle as usize]);
            for a in one {
                for b in other {
                    let near = known.entry((a.min(b), a.max(b))).or_insert(position);
                    groups.join(position, *near);
                }
            }
        }
        let mut found: BTreeMap<usize, Place> = BTreeMap::new();
        for (position, (kind, pair)) in all.into_iter().enumerate() {
            // The worst comes first.
            let place = found.entry(groups.root(position)).or_insert_with(|| Place {
                kind,
                pairs: Vec::new(),
            });
            place.pairs.push(pair);
        }
        found.into_values().collect()
    }
}

/// A mesh where it stands on the plate, ready to be compared.
pub struct Placed {
    pub triangles: Vec<Triangle>,
    pub boxes: Boxes,
}

impl Placed {
    pub fn new(mesh: &Mesh, place: &Transform) -> Self {
        let place = |corners: [[f32; 3]; 3]| corners.map(|c| place.apply(c.map(f64::from)));
        Self::with(mesh.corners().map(place).collect())
    }

    pub fn with(triangles: Vec<Triangle>) -> Self {
        Self {
            boxes: Boxes::new(&triangles),
            triangles,
        }
    }
}

/// Collects what's found, and says when to stop.
struct Search<'a, E> {
    check: &'a dyn Fn() -> Result<(), E>,
    looked: usize,
    seen: usize,
    found: Trouble,
}

/// Why a search stopped before the end.
enum Stop<E> {
    Failed(E),
    Plenty,
}

impl<'a, E> Search<'a, E> {
    fn new(check: &'a dyn Fn() -> Result<(), E>) -> Self {
        Self {
            check,
            looked: 0,
            seen: 0,
            found: Trouble::default(),
        }
    }

    /// Asks now and then whether to go on, and adds a pair if something is wrong with it.
    fn look(&mut self, pair: Pair, kind: impl FnOnce() -> Option<Kind>) -> ControlFlow<Stop<E>> {
        self.looked += 1;
        if self.looked.is_multiple_of(PATIENCE)
            && let Err(error) = (self.check)()
        {
            return ControlFlow::Break(Stop::Failed(error));
        }
        let list = match kind() {
            None => return ControlFlow::Continue(()),
            Some(Kind::Crossing) => &mut self.found.crossing,
            Some(Kind::Doubled) => &mut self.found.doubled,
            Some(Kind::Touching) => &mut self.found.touching,
        };
        if list.len() < MAX_FOUND {
            list.push(pair);
        } else {
            self.found.more = true;
        }
        self.seen += 1;
        // Neighbours that only touch mustn't hide the ones that go through each other.
        if self.seen >= PLENTY || self.found.more && self.found.crossing.len() >= MAX_FOUND {
            self.found.more = true;
            return ControlFlow::Break(Stop::Plenty);
        }
        ControlFlow::Continue(())
    }

    fn finish(self, end: ControlFlow<Stop<E>>) -> Result<Trouble, E> {
        match end {
            ControlFlow::Break(Stop::Failed(error)) => Err(error),
            _ => Ok(self.found.sorted()),
        }
    }
}

/// Which piece each triangle is in.
pub fn numbered(pieces: &[Vec<u32>]) -> Vec<u32> {
    let mut numbers = vec![0; pieces.iter().map(Vec::len).sum()];
    for (number, piece) in (0..).zip(pieces) {
        for triangle in piece {
            numbers[*triangle as usize] = number;
        }
    }
    numbers
}

/// Looks at a mesh by itself, as it's stored. Moving or turning it changes nothing. `pieces` says
/// which piece each triangle is in, and `near` is [`NEAR`] before the part is stretched.
pub fn within<E>(
    mesh: &Mesh,
    pieces: &[u32],
    near: f64,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Trouble, E> {
    check()?;
    let placed = Placed::new(mesh, &Transform::IDENTITY);
    // In a round end that's cut like a cake, every slice meets every other one in the middle.
    // There can be millions of such pairs, and nearly all of them are easy to tell apart.
    let only_meet = |a: u32, b: u32| {
        let [one, other] = [a, b].map(|triangle| mesh.triangles()[triangle as usize]);
        let mut common = (0..3).flat_map(|i| (0..3).map(move |j| (i, j)));
        let mut common = common.by_ref().filter(|(i, j)| one[*i] == other[*j]);
        let (Some((i, j)), None) = (common.next(), common.next()) else {
            return false;
        };
        let [one, other] = [a, b].map(|triangle| &placed.triangles[triangle as usize]);
        let ends = |triangle: &Triangle, at: usize| [1, 2].map(|step| triangle[(at + step) % 3]);
        only_meet_at(one[i], ends(one, i), ends(other, j))
    };
    let mut search = Search::new(check);
    let end = placed.boxes.pairs(near, &mut |a, b| {
        let pair = [a.min(b), a.max(b)];
        search.look(pair, || {
            let easy = pieces[a as usize] == pieces[b as usize] && only_meet(a, b);
            if easy {
                None
            } else {
                wrong(mesh, &placed, pieces, near, pair)
            }
        })
    });
    search.finish(end)
}

/// What's wrong with two triangles of one mesh, if anything is.
fn wrong(mesh: &Mesh, placed: &Placed, pieces: &[u32], near: f64, pair: Pair) -> Option<Kind> {
    let apart = pieces[pair[0] as usize] != pieces[pair[1] as usize];
    let shares = || {
        let [a, b] = pair.map(|triangle| mesh.triangles()[triangle as usize]);
        a.iter().any(|corner| b.contains(corner))
    };
    let [one, other] = pair.map(|number| &placed.triangles[number as usize]);
    match relation(one, other) {
        Relation::Crossing if depth(one, other) > near => Some(Kind::Crossing),
        Relation::Crossing => (!shares()).then_some(Kind::Touching),
        Relation::Overlap => Some(Kind::Doubled),
        // Neighbours touch where they're connected. That's how it should be.
        Relation::Touch(touch) => {
            let odd = if touch.flat { apart } else { !shares() };
            odd.then_some(Kind::Touching)
        }
        Relation::Apart => {
            (apart && !shares() && gap(one, other) <= near).then_some(Kind::Touching)
        }
    }
}

/// How two parts on a plate are in each other's way. The first triangle of each pair is from the
/// first one.
pub fn between<E>(
    one: &Placed,
    other: &Placed,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Trouble, E> {
    check()?;
    let mut search = Search::new(check);
    let end = one.boxes.pairs_with(&other.boxes, NEAR, &mut |a, b| {
        search.look([a, b], || {
            let (one, other) = (&one.triangles[a as usize], &other.triangles[b as usize]);
            match relation(one, other) {
                Relation::Crossing if depth(one, other) > NEAR => Some(Kind::Crossing),
                Relation::Crossing | Relation::Touch(_) => Some(Kind::Touching),
                Relation::Overlap => Some(Kind::Doubled),
                Relation::Apart => (gap(one, other) <= NEAR).then_some(Kind::Touching),
            }
        })
    });
    search.finish(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, convert::Infallible, fs};
    use studio_mesh::{Model, Unit};
    use studio_reference::repository;

    const NEVER: &dyn Fn() -> Result<(), Infallible> = &|| Ok(());

    fn recorded(name: &str) -> Vec<u8> {
        fs::read(repository().join("rust/reference/inputs").join(name)).unwrap()
    }

    fn cube() -> Mesh {
        Mesh::from_stl(&recorded("cube-binary.stl"), Unit::Millimetre).unwrap()
    }

    /// Unit cubes at these places, in one mesh.
    fn cubes(places: &[[f64; 3]]) -> Mesh {
        let cube = cube();
        let (mut corners, mut triangles) = (Vec::new(), Vec::new());
        for place in places {
            let base = corners.len() as u32;
            corners.extend(cube.vertices().iter().map(|vertex| {
                std::array::from_fn::<_, 3, _>(|axis| f64::from(vertex[axis]) + place[axis])
            }));
            let moved = cube.triangles().iter();
            triangles.extend(moved.map(|triangle| triangle.map(|corner| corner + base)));
        }
        Mesh::new(&corners, &triangles).unwrap()
    }

    fn look<E>(mesh: &Mesh, check: &dyn Fn() -> Result<(), E>) -> Result<Trouble, E> {
        within(mesh, &numbered(&mesh.pieces()), NEAR, check)
    }

    fn trouble(places: &[[f64; 3]]) -> Trouble {
        let Ok(found) = look(&cubes(places), NEVER);
        found
    }

    #[test]
    fn a_sound_shape_has_no_trouble() {
        assert!(trouble(&[[0.0; 3]]).is_empty());
        assert!(trouble(&[[0.0; 3], [1.5, 0.0, 0.0]]).is_empty());
        for name in ["assembly.glb", "textured.glb"] {
            for object in Model::from_glb(&recorded(name)).unwrap().objects {
                let Ok(found) = look(&object.mesh, NEVER);
                assert_eq!(found, Trouble::default(), "{name}");
            }
        }
    }

    #[test]
    fn pieces_that_cross_lie_on_each_other_or_touch_are_found() {
        let crossing = trouble(&[[0.0; 3], [0.5, 0.25, 0.125]]);
        assert!(
            crossing.crossing.len() > 3 && crossing.doubled.is_empty(),
            "{crossing:?}"
        );
        // The same cube twice. Every triangle is there two times.
        let twice = trouble(&[[0.0; 3], [0.0; 3]]);
        assert!(
            twice.doubled.len() >= 12 && twice.crossing.is_empty(),
            "{twice:?}"
        );
        // Side by side, with half of a side in common. They share no corners.
        let beside = trouble(&[[0.0; 3], [1.0, 0.5, 0.25]]);
        assert!(!beside.doubled.is_empty() && beside.crossing.is_empty());
        // Edge on edge, and corner on a side.
        let edge = trouble(&[[0.0; 3], [1.0, 1.0, 0.5]]);
        assert!(
            edge.doubled.is_empty() && edge.crossing.is_empty(),
            "{edge:?}"
        );
        assert!(!edge.touching.is_empty());
        // Corner on corner. They share that one, so only the flat ones are told apart.
        let corner = trouble(&[[0.0; 3], [1.0, 1.0, 1.0]]);
        assert!(corner.crossing.is_empty() && corner.doubled.is_empty());
    }

    #[test]
    fn it_stops_when_there_is_plenty_or_nobody_waits() {
        let many = trouble(&[[0.0; 3]; 40]);
        assert!(many.more && many.doubled.len() == MAX_FOUND);
        let places: Vec<_> = (0..400).map(|n| [f64::from(n) * 1.5, 0.0, 0.0]).collect();
        let (mesh, asked) = (cubes(&places), Cell::new(0));
        let stop = || {
            asked.set(asked.get() + 1);
            if asked.get() > 3 {
                Err("enough")
            } else {
                Ok(())
            }
        };
        assert_eq!(look(&mesh, &stop), Err("enough"));
    }

    #[test]
    fn rounding_makes_no_difference() {
        // A little apart, exactly side by side, and a little into each other.
        for off in [-0.004, 0.0, 0.004] {
            let beside = trouble(&[[0.0; 3], [1.0 + off, 0.5, 0.25]]);
            assert!(beside.crossing.is_empty(), "{off}: {beside:?}");
            assert!(!beside.is_empty(), "{off}");
        }
        assert!(trouble(&[[0.0; 3], [1.02, 0.5, 0.25]]).is_empty());
        assert!(!trouble(&[[0.0; 3], [0.98, 0.5, 0.25]]).crossing.is_empty());
    }

    #[test]
    fn each_place_counts_once_by_the_worst_that_happens_there() {
        let kinds = |mesh: &Mesh| -> Vec<Kind> {
            let Ok(found) = look(mesh, NEVER);
            let places = found.places(mesh);
            let pairs: usize = places.iter().map(|place| place.pairs.len()).sum();
            assert_eq!(pairs, found.pairs().count());
            places.iter().map(|place| place.kind).collect()
        };
        // Two cubes that go through each other. Their undersides line up.
        let two = [[0.0; 3], [0.5, 0.25, 0.0]];
        assert_eq!(kinds(&cubes(&two)), [Kind::Crossing]);
        let beside = [[0.0, 9.0, 0.0], [1.0, 9.5, 0.25]];
        let more = [two[0], two[1], beside[0], beside[1]];
        assert_eq!(kinds(&cubes(&more)), [Kind::Crossing, Kind::Doubled]);
        assert_eq!(kinds(&cube()), []);

        // Four pegs through one large plate are four places, though it has only two triangles on
        // each side.
        let stretched = |size: [f64; 3], at: [f64; 3]| {
            let rows = std::array::from_fn(|row| {
                let mut numbers = [0.0; 4];
                numbers[row] = size[row];
                numbers[3] = at[row];
                numbers
            });
            cube().placed(&Transform::new(rows).unwrap()).unwrap()
        };
        let mut parts = vec![stretched([50.0, 50.0, 2.0], [0.0; 3])];
        let corners = [[10.0, 12.0], [31.0, 9.0], [12.0, 35.0], [38.0, 33.0]];
        parts.extend(corners.map(|[x, y]| stretched([3.0, 3.0, 9.0], [x, y, -4.0])));
        let (mut corners, mut triangles) = (Vec::new(), Vec::new());
        for part in &parts {
            let base = corners.len() as u32;
            corners.extend(part.vertices().iter().map(|vertex| vertex.map(f64::from)));
            let own = part.triangles().iter();
            triangles.extend(own.map(|triangle| triangle.map(|corner| corner + base)));
        }
        // Each goes in on one side and out on the other.
        let plate = Mesh::new(&corners, &triangles).unwrap();
        assert_eq!(kinds(&plate), [Kind::Crossing; 8]);
    }

    /// Triangles between a few corners, so they share them, lie on each other and cross all the time.
    #[test]
    fn its_short_cuts_change_nothing() {
        let mut state = 9u64;
        let mut number = |limit: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % limit) as u32
        };
        let mut seen = [0; 3];
        for round in 0..400 {
            let deep = if round % 3 == 0 { 1 } else { 4 };
            let corner = |_| [number(5), number(5), number(deep)].map(|v| f64::from(v) / 7.0);
            let corners: Vec<_> = (0..14).map(corner).collect();
            let triangle = |_| [(); 3].map(|()| number(14));
            let triangles: Vec<_> = (0..16).map(triangle).collect();
            let Ok(mesh) = Mesh::new(&corners, &triangles) else {
                continue;
            };
            let pieces = numbered(&mesh.pieces());
            let placed = Placed::new(&mesh, &Transform::IDENTITY);
            let mut expected = Trouble::default();
            for b in 0..mesh.triangles().len() as u32 {
                for a in 0..b {
                    match wrong(&mesh, &placed, &pieces, NEAR, [a, b]) {
                        None => {}
                        Some(Kind::Crossing) => expected.crossing.push([a, b]),
                        Some(Kind::Doubled) => expected.doubled.push([a, b]),
                        Some(Kind::Touching) => expected.touching.push([a, b]),
                    }
                }
            }
            let expected = expected.sorted();
            let lists = [&expected.crossing, &expected.doubled, &expected.touching];
            for (seen, list) in seen.iter_mut().zip(lists) {
                *seen += list.len();
            }
            let Ok(found) = look(&mesh, NEVER);
            assert_eq!(found, expected, "round {round}");
        }
        assert!(seen.iter().all(|count| *count > 1000), "{seen:?}");
    }

    #[test]
    fn many_that_touch_dont_hide_one_that_goes_through() {
        // A finely divided floor, a block on it, and a peg that goes into it.
        const ACROSS: u32 = 60;
        let place = |i: u32| {
            [
                f64::from(i % (ACROSS + 1)),
                f64::from(i / (ACROSS + 1)),
                0.0,
            ]
        };
        let corners: Vec<_> = (0..(ACROSS + 1).pow(2)).map(place).collect();
        let squares = (0..ACROSS * ACROSS).map(|n| n / ACROSS * (ACROSS + 1) + n % ACROSS);
        let triangles = squares.flat_map(|at| {
            let (right, back) = (at + 1, at + ACROSS + 1);
            [[at, right, back], [right, back + 1, back]]
        });
        let floor = Mesh::new(&corners, &triangles.collect::<Vec<_>>()).unwrap();
        let block = |size: f64, x: f64, z: f64| {
            let rows = [
                [size, 0.0, 0.0, x],
                [0.0, size, 0.0, 3.25],
                [0.0, 0.0, size, z],
            ];
            Placed::new(&cube(), &Transform::new(rows).unwrap())
        };
        let floor = Placed::new(&floor, &Transform::IDENTITY);
        let Ok(on) = between(&floor, &block(50.0, 5.25, 0.0), NEVER);
        assert!(on.more && on.crossing.is_empty() && on.doubled.len() == MAX_FOUND);
        let mut both = block(50.0, 5.25, 0.0).triangles;
        both.extend(block(0.5, 57.25, -0.25).triangles);
        let both = Placed {
            boxes: Boxes::new(&both),
            triangles: both,
        };
        let Ok(found) = between(&floor, &both, NEVER);
        assert!(!found.crossing.is_empty(), "{}", found.doubled.len());
    }

    #[test]
    fn two_parts_in_each_others_way_are_found_where_they_stand() {
        let cube = cube();
        let at = |x: f64, y: f64, z: f64| {
            let rows = [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]];
            Placed::new(&cube, &Transform::new(rows).unwrap())
        };
        let compare = |one: &Placed, other: &Placed| {
            let Ok(found) = between(one, other, NEVER);
            found
        };
        let first = at(10.0, 10.0, 0.0);
        assert!(compare(&first, &at(11.5, 10.0, 0.0)).is_empty());
        let crossing = compare(&first, &at(10.5, 10.25, 0.0));
        assert!(!crossing.crossing.is_empty());
        let beside = compare(&first, &at(11.0, 10.0, 0.0));
        assert!(beside.crossing.is_empty() && !beside.doubled.is_empty());
        let corner = compare(&first, &at(11.0, 11.0, 1.0));
        assert!(corner.crossing.is_empty() && corner.doubled.is_empty());
        assert!(!corner.touching.is_empty());
    }
}
