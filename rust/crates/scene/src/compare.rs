//! What's different between two versions of a project.

use crate::{Object, Scene};
use studio_mesh::{Bounds, Role};

/// A part that isn't the same in both.
#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub object: u32,
    /// What it's called in the later one, if it's there.
    pub name: String,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    New,
    Gone,
    Changed(Vec<Change>),
}

/// The first of two values is the earlier one. Lengths are in millimetres.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// What it was called before.
    Name(String),
    /// It has other triangles now, this many.
    Shape([usize; 2]),
    /// The same shape, but turned, stretched or mirrored.
    Turned,
    /// How large the box around it is.
    Size([[f64; 3]; 2]),
    /// How far the middle of that box moved.
    Moved([f64; 3]),
    /// The ids of the plates it's on.
    Plate([String; 2]),
    /// Both can have the same number, if that's another filament now.
    Filament([Option<u32>; 2]),
    /// The colours or the filaments of single triangles, or where supports and seams go.
    Paint,
    /// Whether and how it prints.
    Use,
}

/// Smaller differences come from rounding.
const SMALLEST: f64 = 0.0005;

fn differs(one: [f64; 3], other: [f64; 3]) -> bool {
    one.iter().zip(other).any(|(a, b)| (a - b).abs() > SMALLEST)
}

fn middle(bounds: &Bounds) -> [f64; 3] {
    std::array::from_fn(|axis| (bounds.min[axis] + bounds.max[axis]) / 2.0)
}

/// Only turns, stretches and mirrors.
fn linear<F>(object: &Object<F>) -> [[f64; 3]; 3] {
    object.transform.rows().map(|[x, y, z, _]| [x, y, z])
}

/// `others` are the filaments that aren't what they were before, although their numbers are the same.
fn changes<F: PartialEq>(old: &Object<F>, new: &Object<F>, others: &[u32]) -> Vec<Change> {
    let mut all = Vec::new();
    let is_other = |id: &u32| others.contains(id);
    if old.name != new.name {
        all.push(Change::Name(old.name.clone()));
    }
    if old.mesh != new.mesh {
        all.push(Change::Shape([old.report.triangles, new.report.triangles]));
    } else {
        let rows = linear(old).into_iter().zip(linear(new));
        // A thousandth of a degree, or a part in 50,000.
        let same =
            |(a, b): ([f64; 3], [f64; 3])| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-5);
        if !rows.into_iter().all(same) {
            all.push(Change::Turned);
        }
    }
    let sizes = [old.bounds.size(), new.bounds.size()];
    if differs(sizes[0], sizes[1]) {
        all.push(Change::Size(sizes));
    }
    let (from, to) = (middle(&old.bounds), middle(&new.bounds));
    if differs(from, to) {
        all.push(Change::Moved(std::array::from_fn(|axis| {
            to[axis] - from[axis]
        })));
    }
    if old.filament != new.filament || new.filament.as_ref().is_some_and(is_other) {
        all.push(Change::Filament([old.filament, new.filament]));
    }
    // Triangles have other numbers in another shape, so their paint can't be compared.
    let paint = |object: &Object<F>| {
        let counts = [
            object.face_filaments.len(),
            object.support_paint.len(),
            object.seam_paint.len(),
            object.vendor_paint.len(),
        ];
        counts.iter().sum::<usize>()
    };
    let painted = if old.mesh == new.mesh {
        old.face_filaments != new.face_filaments
            || new.face_filaments.values().any(is_other)
            || old.support_paint != new.support_paint
            || old.seam_paint != new.seam_paint
            || old.vendor_paint != new.vendor_paint
            || old.colour != new.colour
            || old.corner_colours != new.corner_colours
    } else {
        (paint(old) == 0) != (paint(new) == 0)
    };
    if painted {
        all.push(Change::Paint);
    }
    let used = |object: &Object<F>| -> (Role, bool) { (object.role, object.printable) };
    if used(old) != used(new) {
        all.push(Change::Use);
    }
    all
}

fn find<F>(scene: &Scene<F>, id: u32) -> Option<&Object<F>> {
    scene.objects.iter().find(|object| object.id == id)
}

fn plate_of<F>(scene: &Scene<F>, id: u32) -> Option<&str> {
    let mut plates = scene.plates.iter();
    let plate = plates.find(|plate| plate.objects.contains(&id))?;
    Some(&plate.id)
}

/// Objects keep their numbers from one version to the next. In the order of the later version, and
/// what's gone comes last.
pub fn compare<F: PartialEq>(before: &Scene<F>, after: &Scene<F>) -> Vec<Difference> {
    let filaments = after.filaments.iter();
    let others = filaments.filter(|filament| !before.filaments.contains(filament));
    let others: Vec<u32> = others.map(|filament| filament.id).collect();
    let mut all = Vec::new();
    for new in &after.objects {
        let what = match find(before, new.id) {
            None => What::New,
            Some(old) => {
                let mut changes = changes(old, new, &others);
                let plates = [plate_of(before, new.id), plate_of(after, new.id)];
                if let [Some(from), Some(to)] = plates
                    && from != to
                {
                    changes.push(Change::Plate([from.to_owned(), to.to_owned()]));
                }
                if changes.is_empty() {
                    continue;
                }
                What::Changed(changes)
            }
        };
        all.push(Difference {
            object: new.id,
            name: new.name.clone(),
            what,
        });
    }
    let gone = before
        .objects
        .iter()
        .filter(|old| find(after, old.id).is_none());
    all.extend(gone.map(|old| Difference {
        object: old.id,
        name: old.name.clone(),
        what: What::Gone,
    }));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use studio_mesh::Transform;

    fn part(id: u32) -> Object<i64> {
        let side = 10.0;
        serde_json::from_value(json!({
            "id": id, "name": format!("Part {id}"), "transform": Transform::IDENTITY, "mesh": 1,
            "solid": null,
            "report": {
                "triangles": 12, "vertices": 8, "components": 1, "degenerate": 0,
                "boundary_edges": 0, "non_manifold_edges": 0, "watertight": true,
                "winding_consistent": true, "volume": 1000.0,
            },
            "bounds": {"min": [0.0, 0.0, 0.0], "max": [side, side, side]},
            "role": Role::Model, "printable": true, "filament": 1, "colour": null,
            "vendor_role": null, "texture": null, "import": null, "source": null,
        }))
        .unwrap()
    }

    fn scene(parts: Vec<Object<i64>>) -> Scene<i64> {
        let mut scene = Scene::blank();
        scene.plates[0].objects = parts.iter().map(|part| part.id).collect();
        scene.objects = parts;
        scene
    }

    /// What's different if this is changed.
    fn changed(change: impl FnOnce(&mut Object<i64>)) -> Vec<Change> {
        let mut new = part(1);
        change(&mut new);
        match &compare(&scene(vec![part(1)]), &scene(vec![new]))[..] {
            [] => Vec::new(),
            [
                Difference {
                    what: What::Changed(changes),
                    ..
                },
            ] => changes.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn new_and_missing_parts_are_found() {
        let (before, after) = (scene(vec![part(1), part(2)]), scene(vec![part(1), part(3)]));
        let found = compare(&before, &after);
        let found: Vec<_> = found
            .iter()
            .map(|d| (d.object, &d.name[..], &d.what))
            .collect();
        assert_eq!(
            found,
            [(3, "Part 3", &What::New), (2, "Part 2", &What::Gone)]
        );
        assert_eq!(compare(&before, &before), []);
    }

    #[test]
    fn every_change_of_a_part_is_said() {
        assert_eq!(changed(|_| {}), []);
        let name = Change::Name("Part 1".to_owned());
        assert_eq!(changed(|part| part.name = "Lid".to_owned()), [name]);
        let moved = |part: &mut Object<i64>, by: f64| {
            let mut rows = *part.transform.rows();
            rows[0][3] += by;
            part.transform = Transform::new(rows).unwrap();
            (part.bounds.min[0], part.bounds.max[0]) = (by, 10.0 + by);
        };
        assert_eq!(
            changed(|part| moved(part, 2.5)),
            [Change::Moved([2.5, 0.0, 0.0])]
        );
        // That's only rounding.
        assert_eq!(changed(|part| moved(part, 0.0001)), []);
        let larger = changed(|part| {
            let rows = [
                [2.0, 0.0, 0.0, -5.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ];
            part.transform = Transform::new(rows).unwrap();
            (part.bounds.min[0], part.bounds.max[0]) = (-5.0, 15.0);
        });
        let sizes = Change::Size([[10.0; 3], [20.0, 10.0, 10.0]]);
        assert_eq!(larger, [Change::Turned, sizes]);
        let shape = changed(|part| {
            (part.mesh, part.report.triangles) = (2, 300);
            // Their numbers mean something else now.
            part.face_filaments.insert(250, 1);
        });
        assert_eq!(shape, [Change::Shape([12, 300]), Change::Paint]);
        assert_eq!(
            changed(|part| part.filament = None),
            [Change::Filament([Some(1), None])]
        );
        assert_eq!(
            changed(|part| _ = part.face_filaments.insert(3, 2)),
            [Change::Paint]
        );
        assert_eq!(changed(|part| part.printable = false), [Change::Use]);
    }

    /// The part itself is the same, but it wouldn't look the same.
    #[test]
    fn a_filament_that_changed_is_found_in_its_parts() {
        let mut painted = part(2);
        painted.filament = None;
        painted.face_filaments.insert(3, 1);
        let mut without = part(3);
        without.filament = None;
        let before = scene(vec![part(1), painted, without]);
        let mut after = before.clone();
        after.filaments[0].colour = [255, 0, 0, 255];
        let found = compare(&before, &after).into_iter();
        let found: Vec<_> = found.map(|one| (one.object, one.what)).collect();
        let filament = Change::Filament([Some(1), Some(1)]);
        assert_eq!(
            found,
            [
                (1, What::Changed(vec![filament])),
                (2, What::Changed(vec![Change::Paint])),
            ]
        );
    }

    #[test]
    fn a_part_on_another_plate_is_found() {
        let before = scene(vec![part(1), part(2)]);
        let mut after = before.clone();
        after.plates.push(crate::Plate {
            id: "2".to_owned(),
            name: None,
            objects: vec![2],
        });
        after.plates[0].objects.pop();
        let found = compare(&before, &after);
        let plates = Change::Plate(["1".to_owned(), "2".to_owned()]);
        assert_eq!(found[0].what, What::Changed(vec![plates]));
        assert_eq!((found.len(), found[0].object), (1, 2));
    }
}
