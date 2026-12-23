//! Places where a surface goes through itself, lies on itself or touches itself, and where two
//! parts do that to each other.

use crate::{
    boxes::Boxes,
    relation::{Relation, Triangle, relation},
};
use serde::{Deserialize, Serialize};
use std::ops::ControlFlow;
use studio_mesh::{Mesh, Transform};

/// It stops looking once it has found this many. That's plenty to see where the trouble is.
pub const MAX_FOUND: usize = 1000;
/// How many pairs it looks at before it asks again whether to go on.
const PATIENCE: usize = 4096;

/// Two triangles, by their numbers.
pub type Pair = [u32; 2];

/// What's wrong with one mesh. The lists are in order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trouble {
    /// They go through each other.
    pub crossing: Vec<Pair>,
    /// They lie on each other.
    pub doubled: Vec<Pair>,
    /// They touch, but aren't connected there. Slicers may or may not join them.
    pub touching: Vec<Pair>,
    /// There may be more, because it stopped at [`MAX_FOUND`].
    pub more: bool,
}

impl Trouble {
    pub fn is_empty(&self) -> bool {
        self.crossing.is_empty() && self.doubled.is_empty() && self.touching.is_empty()
    }

    fn count(&self) -> usize {
        self.crossing.len() + self.doubled.len() + self.touching.len()
    }

    fn sorted(mut self) -> Self {
        for list in [&mut self.crossing, &mut self.doubled, &mut self.touching] {
            list.sort_unstable();
        }
        self
    }
}

/// A mesh where it stands on the plate, ready to be compared.
pub struct Placed {
    pub(crate) triangles: Vec<Triangle>,
    pub(crate) boxes: Boxes,
}

impl Placed {
    pub fn new(mesh: &Mesh, place: &Transform) -> Self {
        let place = |corners: [[f32; 3]; 3]| corners.map(|c| place.apply(c.map(f64::from)));
        let triangles: Vec<_> = mesh.corners().map(place).collect();
        Self {
            boxes: Boxes::new(&triangles),
            triangles,
        }
    }
}

/// Asks `check` now and then, and fails when it does.
struct Asking<'a, E> {
    check: &'a dyn Fn() -> Result<(), E>,
    count: usize,
}

impl<E> Asking<'_, E> {
    fn ask(&mut self) -> Result<(), E> {
        self.count += 1;
        if self.count.is_multiple_of(PATIENCE) {
            (self.check)()?;
        }
        Ok(())
    }
}

/// Looks at a mesh by itself, as it's stored. Moving, turning or stretching it changes nothing.
pub fn within<E>(mesh: &Mesh, check: &dyn Fn() -> Result<(), E>) -> Result<Trouble, E> {
    check()?;
    let placed = Placed::new(mesh, &Transform::IDENTITY);
    let mut pieces = vec![0; mesh.triangles().len()];
    for (number, piece) in (0u32..).zip(mesh.pieces()) {
        for triangle in piece {
            pieces[triangle as usize] = number;
        }
    }
    let shares = |a: u32, b: u32| {
        let [a, b] = [a, b].map(|triangle| mesh.triangles()[triangle as usize]);
        a.iter().any(|corner| b.contains(corner))
    };
    let mut asking = Asking { check, count: 0 };
    let mut found = Trouble::default();
    let done = placed.boxes.pairs(&mut |a, b| {
        if let Err(error) = asking.ask() {
            return ControlFlow::Break(Err(error));
        }
        let pair = [a.min(b), a.max(b)];
        match placed.relation(a, &placed, b) {
            Relation::Apart => {}
            Relation::Crossing => found.crossing.push(pair),
            Relation::Overlap => found.doubled.push(pair),
            Relation::Touch(touch) => {
                // Neighbours touch where they're connected. That's how it should be.
                let apart = pieces[a as usize] != pieces[b as usize];
                if touch.flat && apart || !touch.flat && !shares(a, b) {
                    found.touching.push(pair);
                }
            }
        }
        if found.count() >= MAX_FOUND {
            return ControlFlow::Break(Ok(()));
        }
        ControlFlow::Continue(())
    });
    if let ControlFlow::Break(stopped) = done {
        stopped?;
        found.more = true;
    }
    Ok(found.sorted())
}

/// How two parts on a plate are in each other's way. The first triangle of each pair is from the
/// first one.
pub fn between<E>(
    one: &Placed,
    other: &Placed,
    check: &dyn Fn() -> Result<(), E>,
) -> Result<Trouble, E> {
    check()?;
    let mut asking = Asking { check, count: 0 };
    let mut found = Trouble::default();
    let done = one.boxes.pairs_with(&other.boxes, &mut |a, b| {
        if let Err(error) = asking.ask() {
            return ControlFlow::Break(Err(error));
        }
        match one.relation(a, other, b) {
            Relation::Apart => {}
            Relation::Crossing => found.crossing.push([a, b]),
            Relation::Overlap => found.doubled.push([a, b]),
            Relation::Touch(_) => found.touching.push([a, b]),
        }
        if found.count() >= MAX_FOUND {
            return ControlFlow::Break(Ok(()));
        }
        ControlFlow::Continue(())
    });
    if let ControlFlow::Break(stopped) = done {
        stopped?;
        found.more = true;
    }
    Ok(found.sorted())
}

impl Placed {
    fn relation(&self, own: u32, other: &Self, number: u32) -> Relation {
        relation(
            &self.triangles[own as usize],
            &other.triangles[number as usize],
        )
    }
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

    fn trouble(places: &[[f64; 3]]) -> Trouble {
        let Ok(found) = within(&cubes(places), NEVER);
        found
    }

    #[test]
    fn a_sound_shape_has_no_trouble() {
        assert!(trouble(&[[0.0; 3]]).is_empty());
        assert!(trouble(&[[0.0; 3], [1.5, 0.0, 0.0]]).is_empty());
        for name in ["assembly.glb", "textured.glb"] {
            for object in Model::from_glb(&recorded(name)).unwrap().objects {
                let Ok(found) = within(&object.mesh, NEVER);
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
        assert_eq!(within(&mesh, &stop), Err("enough"));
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
