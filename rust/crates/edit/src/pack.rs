//! Fitting parts on as few plates as possible. They're taken for the boxes around them, seen from
//! above, and may be turned by a quarter.

use crate::{EditError, Editor, MAX_GAP, Result, need, number_within};
use std::collections::{BTreeMap, BTreeSet};
use studio_mesh::Bounds;

/// Parts that stay the way they are to each other: one object, or a group.
struct Unit {
    objects: Vec<u32>,
    bounds: Bounds,
    /// The filaments that it's printed with. `None` stands for one that isn't chosen yet.
    filaments: BTreeSet<Option<u32>>,
}

impl Unit {
    /// Across and deep.
    fn size(&self) -> [f64; 2] {
        let [across, deep, _] = self.bounds.size();
        [across, deep]
    }
}

/// Where a unit goes: its corner with the smallest numbers, and whether it's turned.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Spot {
    plate: usize,
    at: [f64; 2],
    turned: bool,
}

/// A free part of a plate. These overlap each other, so every place that's large enough is in one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Free {
    at: [f64; 2],
    size: [f64; 2],
}

impl Free {
    fn has_room_for(&self, size: [f64; 2]) -> bool {
        // Sizes come from adding up numbers that aren't exact.
        (0..2).all(|axis| size[axis] <= self.size[axis] + 1e-9)
    }

    fn is_in(&self, other: &Self) -> bool {
        (0..2).all(|axis| {
            self.at[axis] >= other.at[axis]
                && self.at[axis] + self.size[axis] <= other.at[axis] + other.size[axis]
        })
    }

    /// What's left on each side of something that's put down.
    fn without(&self, at: [f64; 2], size: [f64; 2]) -> Vec<Self> {
        let end = |axis: usize| self.at[axis] + self.size[axis];
        let beside =
            (0..2).any(|axis| at[axis] >= end(axis) || at[axis] + size[axis] <= self.at[axis]);
        if beside {
            return vec![*self];
        }
        let mut left = Vec::new();
        for axis in 0..2 {
            let mut before = *self;
            before.size[axis] = at[axis] - self.at[axis];
            let mut after = *self;
            after.at[axis] = at[axis] + size[axis];
            after.size[axis] = end(axis) - after.at[axis];
            left.extend(
                [before, after]
                    .into_iter()
                    .filter(|free| free.size[axis] > 1e-9),
            );
        }
        left
    }
}

/// Puts these sizes on plates, in this order, each where it leaves the least room beside it. `None`
/// if one of them is too large for a plate. `sizes` and `room` have the space between parts in them.
fn put_down(sizes: &[[f64; 2]], order: &[usize], room: [f64; 2]) -> Option<Vec<Spot>> {
    let whole = Free {
        at: [0.0; 2],
        size: room,
    };
    let mut plates: Vec<Vec<Free>> = Vec::new();
    let nowhere = Spot {
        plate: 0,
        at: [0.0; 2],
        turned: false,
    };
    let mut spots = vec![nowhere; sizes.len()];
    for unit in order {
        let [across, deep] = sizes[*unit];
        let ways = [([across, deep], false), ([deep, across], true)];
        let best = |frees: &[Free]| {
            let mut found: Option<([f64; 2], Free, bool, [f64; 2])> = None;
            for (free, (size, turned)) in frees.iter().flat_map(|f| ways.map(|way| (f, way))) {
                if !free.has_room_for(size) {
                    continue;
                }
                let spare = [free.size[0] - size[0], free.size[1] - size[1]];
                let score = [spare[0].min(spare[1]), spare[0].max(spare[1])];
                // As they are, unless turning is really better.
                let better = found.is_none_or(|(known, ..)| {
                    score[0] < known[0] - 1e-6 || score[0] <= known[0] && score[1] < known[1] - 1e-6
                });
                if better {
                    found = Some((score, *free, turned, size));
                }
            }
            found
        };
        let mut place = None;
        for (number, frees) in plates.iter().enumerate() {
            if let Some((_, free, turned, size)) = best(frees) {
                place = Some((number, free, turned, size));
                break;
            }
        }
        if place.is_none() {
            let (_, free, turned, size) = best(&[whole])?;
            plates.push(vec![whole]);
            place = Some((plates.len() - 1, free, turned, size));
        }
        let (plate, free, turned, size) = place?;
        let at = free.at;
        spots[*unit] = Spot { plate, at, turned };
        let left: Vec<Free> = plates[plate]
            .iter()
            .flat_map(|f| f.without(at, size))
            .collect();
        // Those inside another one say nothing new.
        let mut kept: Vec<Free> = Vec::new();
        for free in left {
            if !kept.iter().any(|other| free.is_in(other)) {
                kept.retain(|other| !other.is_in(&free));
                kept.push(free);
            }
        }
        plates[plate] = kept;
    }
    Some(spots)
}

/// The best of a few orders: the fewest plates, then the least on the last one.
fn pack(sizes: &[[f64; 2]], room: [f64; 2]) -> Option<Vec<Spot>> {
    let by: [fn([f64; 2]) -> f64; 4] = [
        |[a, b]| a * b,
        |[a, b]| a.max(b),
        |[a, b]| a + b,
        |[a, b]| a.min(b),
    ];
    let mut best: Option<((usize, f64), Vec<Spot>)> = None;
    for measure in by {
        let mut order: Vec<usize> = (0..sizes.len()).collect();
        order.sort_by(|a, b| measure(sizes[*b]).total_cmp(&measure(sizes[*a])));
        let spots = put_down(sizes, &order, room)?;
        let last = spots.iter().map(|spot| spot.plate).max().unwrap_or(0);
        let there = spots
            .iter()
            .zip(sizes)
            .filter(|(spot, _)| spot.plate == last);
        let score = (last, there.map(|(_, [a, b])| a * b).sum::<f64>());
        if best.as_ref().is_none_or(|(known, _)| score < *known) {
            best = Some((score, spots));
        }
    }
    best.map(|(_, spots)| spots)
}

impl<F: Clone> Editor<'_, F> {
    /// The groups and single objects on these plates.
    fn units(&self, plates: &[usize]) -> Vec<Unit> {
        let mut units: Vec<(Option<u32>, Unit)> = Vec::new();
        let on = |plate: &usize| self.scene.plates[*plate].objects.iter();
        let mut left_over = Vec::new();
        for id in plates.iter().flat_map(on) {
            let object = self.scene.objects.iter().find(|object| object.id == *id);
            let Some(object) = object else { continue };
            let mut filaments = BTreeSet::new();
            if object.printable {
                filaments.insert(object.filament);
                filaments.extend(object.face_filaments.values().map(|id| Some(*id)));
            }
            let unit = Unit {
                objects: vec![*id],
                bounds: object.bounds,
                filaments,
            };
            let known = units.iter_mut();
            let mut known =
                known.filter(|(group, _)| object.group.is_some() && *group == object.group);
            match known.next() {
                Some((_, known)) => known.take_in(unit),
                // It's about the part that it's in, so it goes along with that.
                None if !object.printable && object.group.is_none() => left_over.push(unit),
                None => units.push((object.group, unit)),
            }
        }
        for unit in left_over {
            let meets = |(_, other): &&mut (_, Unit)| {
                let (a, b) = (&unit.bounds, &other.bounds);
                (0..3).all(|axis| a.min[axis] < b.max[axis] && b.min[axis] < a.max[axis])
            };
            match units.iter_mut().find(meets) {
                Some((_, other)) => other.take_in(unit),
                None => units.push((None, unit)),
            }
        }
        units.into_iter().map(|(_, unit)| unit).collect()
    }

    /// Puts everything that's on this plate on as few plates as possible, or everything there is. Then
    /// each plate gets one filament, because that's what can be sliced.
    pub fn pack(
        &mut self,
        plate: Option<&str>,
        bed: [f64; 2],
        gap: f64,
        margin: f64,
    ) -> Result<()> {
        need(
            [gap, margin]
                .iter()
                .all(|value| number_within(*value, 0.0, MAX_GAP)),
            "Leave between 0 and 100 mm of space.",
        )?;
        need(
            bed.iter().all(|side| number_within(*side, 0.02, 10_000.0)),
            "The bed's size can't be used.",
        )?;
        let from: Vec<usize> = match plate {
            Some(plate) => vec![self.find_plate(plate)?],
            None => (0..self.scene.plates.len()).collect(),
        };
        let units = self.units(&from);
        // Each part takes the space on its far sides with it.
        let room = bed.map(|side| side - 2.0 * margin + gap);
        for unit in &units {
            let [across, deep] = unit.size().map(|side| side + gap);
            let fits = |[a, b]: [f64; 2]| a <= room[0] + 1e-9 && b <= room[1] + 1e-9;
            if !fits([across, deep]) && !fits([deep, across]) {
                let first = unit.objects[0];
                let object = self.scene.objects.iter().find(|object| object.id == first);
                let name = object.map_or("A part", |object| &object.name[..]);
                return Err(EditError::new(format!(
                    "{name} doesn't fit on the bed, whichever way it's turned."
                )));
            }
        }
        let mut kinds: BTreeMap<BTreeSet<Option<u32>>, Vec<usize>> = BTreeMap::new();
        for (number, unit) in units.iter().enumerate() {
            let kind = match plate {
                Some(_) => BTreeSet::new(),
                None => unit.filaments.clone(),
            };
            kinds.entry(kind).or_default().push(number);
        }
        // What was first stays first.
        let mut kinds: Vec<Vec<usize>> = kinds.into_values().collect();
        kinds.sort();
        let mut plates: Vec<Vec<(usize, Spot)>> = Vec::new();
        for kind in kinds {
            let sizes = kind
                .iter()
                .map(|unit| units[*unit].size().map(|side| side + gap));
            let sizes: Vec<_> = sizes.collect();
            let spots = pack(&sizes, room).ok_or_else(|| EditError::new("There's no room."))?;
            let first = plates.len();
            for (unit, spot) in kind.into_iter().zip(spots) {
                let number = first + spot.plate;
                plates.resize_with(plates.len().max(number + 1), Vec::new);
                plates[number].push((unit, spot));
            }
        }

        for plate in &from {
            self.scene.plates[*plate].objects.clear();
        }
        let mut onto = from.clone();
        while onto.len() < plates.len() {
            self.add_plate()?;
            onto.push(self.scene.plates.len() - 1);
        }
        for (plate, spots) in onto.iter().zip(&plates) {
            // In the middle of the bed.
            let reach: [f64; 2] = std::array::from_fn(|axis| {
                let ends = spots.iter().map(|(unit, spot)| {
                    let size = units[*unit].size();
                    spot.at[axis] + size[if spot.turned { 1 - axis } else { axis }]
                });
                ends.fold(0.0, f64::max)
            });
            for (unit, spot) in spots {
                let aside = [0, 1].map(|axis| (bed[axis] - reach[axis]) / 2.0 + spot.at[axis]);
                self.set_down(&units[*unit], aside, spot.turned)?;
                let there = &mut self.scene.plates[*plate].objects;
                there.extend(&units[*unit].objects);
            }
        }
        // What's empty now and never had a name isn't of any use.
        let empty = |plate: &studio_scene::Plate| plate.objects.is_empty() && plate.name.is_none();
        let spare: Vec<String> = onto
            .iter()
            .skip(plates.len().max(1))
            .map(|plate| &self.scene.plates[*plate])
            .filter(|plate| empty(plate))
            .map(|plate| plate.id.clone())
            .collect();
        self.scene.plates.retain(|plate| !spare.contains(&plate.id));
        Ok(())
    }

    /// Moves a unit so that its corner is here, on the bed.
    fn set_down(&mut self, unit: &Unit, at: [f64; 2], turned: bool) -> Result<()> {
        let mut bounds = unit.bounds;
        if turned {
            let middle = std::array::from_fn(|axis| (bounds.min[axis] + bounds.max[axis]) / 2.0);
            self.quarter_turn(&unit.objects, middle)?;
            let there = self.find(&unit.objects)?;
            let boxes = there
                .iter()
                .map(|object| self.scene.objects[*object].bounds);
            bounds = boxes.reduce(|all, one| all.with(&one)).unwrap_or(bounds);
        }
        let [left, front, bottom] = bounds.min;
        self.move_by(&unit.objects, [at[0] - left, at[1] - front, -bottom])
    }
}

impl Unit {
    fn take_in(&mut self, other: Self) {
        self.objects.extend(other.objects);
        self.bounds = self.bounds.with(&other.bounds);
        self.filaments.extend(other.filaments);
    }
}
