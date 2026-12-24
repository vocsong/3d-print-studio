//! Fitting parts on plates.

mod common;

use common::Project;
use studio_edit::{Edit, EditError, apply};
use studio_mesh::{Bounds, Transform};
use studio_scene::Object;

const BED: [f64; 2] = [256.0; 2];
const GAP: f64 = 6.0;
const MARGIN: f64 = 8.0;

/// Always the same numbers, from 0 to 1.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 40) as f64 / (1u64 << 24) as f64
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + self.roll() * (high - low)
    }
}

/// Boxes of these sizes, all in the same place on the first plate.
fn boxes(sizes: &[[f64; 3]]) -> Project {
    let mut project = Project::from_model("cube-binary.stl");
    let one = project.scene.objects.remove(0);
    let mesh = project.files.find(&one.mesh).unwrap();
    let (corner, side) = (mesh.bounds().min, mesh.bounds().size());
    for (id, size) in (1..).zip(sizes) {
        let rows = std::array::from_fn(|row| {
            let factor = size[row] / side[row];
            let mut numbers = [0.0; 4];
            (numbers[row], numbers[3]) = (factor, 50.0 - factor * corner[row]);
            numbers
        });
        let transform = Transform::new(rows).unwrap();
        project.scene.objects.push(Object {
            id,
            name: format!("Box {id}"),
            bounds: mesh.placed_bounds(&transform).unwrap(),
            transform,
            ..one.clone()
        });
    }
    let all = project.scene.objects.iter().map(|object| object.id);
    project.scene.plates[0].objects = all.collect();
    project
}

fn pack(project: &Project, plate: Option<&str>) -> Result<Project, EditError> {
    let edit = Edit::Pack {
        plate: plate.map(str::to_owned),
        bed: BED,
        gap: GAP,
        margin: MARGIN,
    };
    let scene = apply(&project.scene, &edit, &|file| project.files.find(file))?;
    Ok(Project {
        scene,
        files: project.files.clone(),
    })
}

fn object(project: &Project, id: u32) -> &Object<String> {
    let mut objects = project.scene.objects.iter();
    objects.find(|object| object.id == id).unwrap()
}

/// How many plates have something on them. Everything on them has to be in its place.
fn check(before: &Project, after: &Project) -> usize {
    let scene = &after.scene;
    scene.check().unwrap();
    let mut ids: Vec<_> = scene
        .plates
        .iter()
        .flat_map(|plate| &plate.objects)
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        before
            .scene
            .objects
            .iter()
            .map(|o| &o.id)
            .collect::<Vec<_>>()
    );
    for plate in &scene.plates {
        let there: Vec<_> = plate.objects.iter().map(|id| object(after, *id)).collect();
        for (number, one) in there.iter().enumerate() {
            let Bounds { min, max } = one.bounds;
            for axis in 0..2 {
                assert!(min[axis] > MARGIN - 1e-6 && max[axis] < BED[axis] - MARGIN + 1e-6);
            }
            for other in &there[number + 1..] {
                if one.group.is_some() && one.group == other.group {
                    continue;
                }
                let apart = (0..2).any(|axis| {
                    let (a, b) = (&one.bounds, &other.bounds);
                    a.min[axis] - b.max[axis] > GAP - 1e-6 || b.min[axis] - a.max[axis] > GAP - 1e-6
                });
                assert!(apart, "{} and {}", one.name, other.name);
            }
        }
        // All of it together is in the middle of the bed, and on it.
        let boxes = there.iter().map(|object| object.bounds);
        if let Some(all) = boxes.reduce(|a, b| a.with(&b)) {
            for (axis, bed) in BED.into_iter().enumerate() {
                let middle = (all.min[axis] + all.max[axis]) / 2.0;
                assert!((middle - bed / 2.0).abs() < 1e-6, "{middle}");
            }
            assert!(all.min[2].abs() < 1e-6);
        }
    }
    scene
        .plates
        .iter()
        .filter(|plate| !plate.objects.is_empty())
        .count()
}

#[test]
fn whatever_is_on_a_plate_finds_a_place() {
    let mut dice = Dice(7);
    for round in 0..60 {
        let count = 1 + (dice.roll() * 60.0) as usize;
        let most = [30.0, 90.0, 239.0][round % 3];
        let size = |dice: &mut Dice| [(); 3].map(|()| dice.between(2.0, most));
        let sizes: Vec<_> = (0..count).map(|_| size(&mut dice)).collect();
        let before = boxes(&sizes);
        let after = pack(&before, Some("1")).unwrap();
        let plates = check(&before, &after);
        // How much there is to put down, and how much one plate can take.
        let needed: f64 = sizes.iter().map(|[a, b, _]| (a + GAP) * (b + GAP)).sum();
        let least = (needed / (246.0 * 246.0)).ceil() as usize;
        assert!(plates >= least);
        // Small parts leave little room, and large ones more.
        let most = [least + 1, least + 1, least * 2 + 1][round % 3];
        assert!(plates <= most, "{plates} plates for {least}, round {round}");
        // Doing it again changes nothing that matters.
        assert_eq!(check(&before, &pack(&after, Some("1")).unwrap()), plates);
    }
}

#[test]
fn parts_are_only_turned_if_that_helps() {
    // Two that fit next to each other as they are.
    let before = boxes(&[[230.0, 110.0, 5.0], [230.0, 110.0, 5.0]]);
    let after = pack(&before, Some("1")).unwrap();
    assert_eq!(check(&before, &after), 1);
    for id in [1, 2] {
        let size = object(&after, id).bounds.size();
        assert!((size[0] - 230.0).abs() < 1e-6, "{size:?}");
    }
    // One of these has to be turned.
    let before = boxes(&[[230.0, 110.0, 5.0], [110.0, 230.0, 5.0]]);
    let after = pack(&before, Some("1")).unwrap();
    assert_eq!(check(&before, &after), 1);
    let across = [1, 2].map(|id| object(&after, id).bounds.size()[0].round());
    assert_eq!(across[0], across[1]);
    // That leaves no traces of sines.
    let rows = object(&after, if across[0] == 230.0 { 2 } else { 1 })
        .transform
        .rows()
        .concat();
    assert!(
        rows.iter().filter(|number| **number == 0.0).count() >= 6,
        "{rows:?}"
    );
}

#[test]
fn what_does_not_fit_goes_on_new_plates() {
    let mut before = boxes(&[[150.0, 150.0, 5.0]; 3]);
    let edit = |project: &mut Project, edit: Edit| {
        let scene = apply(&project.scene, &edit, &|file| project.files.find(file));
        project.scene = scene.unwrap();
    };
    edit(&mut before, Edit::AddPlate);
    let id = before.scene.plates[1].id.clone();
    edit(
        &mut before,
        Edit::MoveToPlate {
            objects: vec![3],
            plate: id.clone(),
        },
    );
    let second = object(&before, 3).transform;
    let after = pack(&before, Some("1")).unwrap();
    let plates: Vec<_> = after
        .scene
        .plates
        .iter()
        .map(|p| p.objects.clone())
        .collect();
    // The other plate has room, but it isn't the one that was asked about.
    assert_eq!(plates, [vec![1], vec![3], vec![2]]);
    assert_eq!(object(&after, 3).transform, second);
    // All of them together still need three.
    let all = pack(&after, None).unwrap();
    assert_eq!(check(&before, &all), 3);

    // Too large for any plate.
    let long = boxes(&[[20.0; 3], [241.0, 5.0, 5.0]]);
    let refused = pack(&long, Some("1")).err().unwrap().to_string();
    assert_eq!(
        refused,
        "Box 2 doesn't fit on the bed, whichever way it's turned."
    );
    // The last bit that fits.
    let long = boxes(&[[240.0, 240.0, 5.0]]);
    assert_eq!(check(&long, &pack(&long, Some("1")).unwrap()), 1);
    let nothing = boxes(&[]);
    assert_eq!(check(&nothing, &pack(&nothing, Some("1")).unwrap()), 0);
    assert!(pack(&nothing, Some("9")).is_err());
}

#[test]
fn groups_and_what_is_cut_out_of_a_part_stay_as_they_are() {
    let mut before = boxes(&[
        [60.0, 20.0, 5.0],
        [10.0, 90.0, 40.0],
        [70.0; 3],
        [5.0; 3],
        [5.0; 3],
    ]);
    let place = |object: &mut Object<String>, by: [f64; 3]| {
        let mut rows = *object.transform.rows();
        for axis in 0..3 {
            rows[axis][3] += by[axis];
            object.bounds.min[axis] += by[axis];
            object.bounds.max[axis] += by[axis];
        }
        object.transform = Transform::new(rows).unwrap();
    };
    let objects = &mut before.scene.objects;
    // A lamp with its foot in the air, a block with a cut-out, and a cut-out in the middle of nowhere.
    (objects[0].group, objects[1].group) = (Some(1), Some(1));
    place(&mut objects[0], [0.0, 0.0, 30.0]);
    place(&mut objects[1], [25.0, -35.0, 60.0]);
    place(&mut objects[2], [100.0, 100.0, 0.0]);
    (objects[3].printable, objects[4].printable) = (false, false);
    place(&mut objects[3], [130.0, 120.0, 20.0]);
    place(&mut objects[4], [-40.0, 0.0, 9.0]);
    let after = pack(&before, Some("1")).unwrap();
    after.scene.check().unwrap();
    // How the second is from the first, seen by the first.
    let between = |project: &Project, one: u32, other: u32| {
        let (one, other) = (object(project, one), object(project, other));
        let middle = other.bounds.min.map(|side| side + 0.1);
        one.transform.undo(middle)
    };
    let turned = object(&after, 1).transform.rows()[0][0] == 0.0;
    assert!(!turned, "there's room enough");
    for pair in [(1, 2), (3, 4)] {
        let (old, new) = (
            between(&before, pair.0, pair.1),
            between(&after, pair.0, pair.1),
        );
        for (old, new) in old.iter().zip(new) {
            assert!((old - new).abs() < 1e-9, "{pair:?}");
        }
    }
    // The group's lowest part is on the bed, and the other one is above it.
    assert!(object(&after, 1).bounds.min[2].abs() < 1e-9);
    assert!((object(&after, 2).bounds.min[2] - 30.0).abs() < 1e-9);
}

#[test]
fn each_plate_gets_one_filament_if_all_are_arranged() {
    let mut before = boxes(&[[40.0; 3]; 8]);
    let filaments = studio_scene::Scene::<String>::blank().filaments.remove(0);
    before.scene.filaments = (1..=3)
        .map(|id| studio_scene::Filament {
            id,
            ..filaments.clone()
        })
        .collect();
    for (number, object) in before.scene.objects.iter_mut().enumerate() {
        object.filament = [Some(1), Some(2), None][number % 3];
    }
    // This one is painted with another one.
    before.scene.objects[0].face_filaments.insert(0, 2);
    let edit = Edit::AddPlate;
    before.scene = apply(&before.scene, &edit, &|file| before.files.find(file)).unwrap();
    before.scene.plates[1].name = Some("Later".to_owned());
    let after = pack(&before, None).unwrap();
    assert_eq!(check(&before, &after), 4);
    let on = |plate: usize| &after.scene.plates[plate].objects[..];
    // In the order that they were in before.
    assert_eq!(
        [on(0), on(1), on(2), on(3)],
        [&[1][..], &[2, 5, 8], &[3, 6], &[4, 7]]
    );

    // With one filament, one plate is enough again. A plate with a name stays.
    let mut one = after;
    for object in &mut one.scene.objects {
        object.filament = Some(1);
        object.face_filaments.clear();
    }
    let one = pack(&one, None).unwrap();
    assert_eq!(check(&before, &one), 1);
    let names: Vec<_> = one
        .scene
        .plates
        .iter()
        .map(|plate| plate.name.as_deref())
        .collect();
    assert_eq!(names, [None, Some("Later")]);
}
