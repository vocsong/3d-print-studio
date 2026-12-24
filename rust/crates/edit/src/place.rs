//! Moving, turning and resizing objects.

use crate::{
    Axis, Editor, LARGEST_SCALE, MAX_GAP, MAX_TURN, Result, SMALLEST_SCALE, need, number_within,
    usable_place,
};
use std::collections::BTreeMap;
use studio_mesh::{Bounds, Transform};

type Rows = [[f64; 4]; 3];
/// Only turns, stretches and mirrors.
type Linear = [[f64; 3]; 3];

fn moved(transform: &Transform, by: [f64; 3]) -> Result<Transform> {
    let mut rows = *transform.rows();
    for (row, by) in rows.iter_mut().zip(by) {
        row[3] += by;
    }
    Ok(Transform::new(rows)?)
}

/// Applies `change` on top, keeping the point `around` where it is.
fn changed(transform: &Transform, change: &Linear, around: [f64; 3]) -> Result<Transform> {
    let rows = transform.rows();
    let result: Rows = std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let sum = |part: &dyn Fn(usize) -> f64| -> f64 {
                (0..3).map(|i| change[row][i] * part(i)).sum()
            };
            if column < 3 {
                sum(&|i| rows[i][column])
            } else {
                around[row] + sum(&|i| rows[i][3] - around[i])
            }
        })
    });
    Ok(Transform::new(result)?)
}

/// Around X first, then Y, then Z.
fn rotation(degrees: [f64; 3]) -> Linear {
    let [(d, a), (e, b), (f, c)] = degrees.map(|angle| angle.to_radians().sin_cos());
    [
        [c * b, c * e * d - f * a, c * e * a + f * d],
        [f * b, f * e * d + c * a, f * e * a - c * d],
        [-e, b * d, b * a],
    ]
}

fn stretch(factors: [f64; 3]) -> Linear {
    let [x, y, z] = factors;
    [[x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]]
}

fn middle(bounds: &Bounds) -> [f64; 3] {
    std::array::from_fn(|axis| (bounds.min[axis] + bounds.max[axis]) / 2.0)
}

impl<F: Clone> Editor<'_, F> {
    pub(crate) fn put(&mut self, position: usize, transform: Transform) -> Result<()> {
        let file = self.scene.objects[position].mesh.clone();
        let mesh = self.workshop.mesh(&file)?;
        let object = &mut self.scene.objects[position];
        object.bounds = mesh.placed_bounds(&transform)?;
        object.transform = transform;
        Ok(())
    }

    pub fn move_by(&mut self, objects: &[u32], by: [f64; 3]) -> Result<()> {
        usable_place(&by)?;
        for position in self.find(objects)? {
            let transform = moved(&self.scene.objects[position].transform, by)?;
            self.put(position, transform)?;
        }
        Ok(())
    }

    fn change(&mut self, objects: &[u32], by: &Linear, around: Option<[f64; 3]>) -> Result<()> {
        usable_place(around.as_ref().map_or(&[], |point| &point[..]))?;
        for position in self.find(objects)? {
            let object = &self.scene.objects[position];
            let around = around.unwrap_or_else(|| middle(&object.bounds));
            let transform = changed(&object.transform, by, around)?;
            self.put(position, transform)?;
        }
        Ok(())
    }

    pub fn turn(
        &mut self,
        objects: &[u32],
        degrees: [f64; 3],
        around: Option<[f64; 3]>,
    ) -> Result<()> {
        need(
            degrees
                .iter()
                .all(|angle| number_within(*angle, -MAX_TURN, MAX_TURN)),
            "Turn by 3,600 degrees or less.",
        )?;
        self.change(objects, &rotation(degrees), around)
    }

    /// By 90 degrees around a line that goes straight up. Without sines, which are never quite 0.
    pub fn quarter_turn(&mut self, objects: &[u32], around: [f64; 3]) -> Result<()> {
        let quarter = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        self.change(objects, &quarter, Some(around))
    }

    pub fn scale(
        &mut self,
        objects: &[u32],
        factors: [f64; 3],
        around: Option<[f64; 3]>,
    ) -> Result<()> {
        need(
            factors
                .iter()
                .all(|factor| number_within(*factor, SMALLEST_SCALE, LARGEST_SCALE)),
            "Resize by 0.0001 to 1,000 times.",
        )?;
        self.change(objects, &stretch(factors), around)
    }

    pub fn mirror(&mut self, objects: &[u32], axis: Axis, around: Option<[f64; 3]>) -> Result<()> {
        let factors = match axis {
            Axis::X => [-1.0, 1.0, 1.0],
            Axis::Y => [1.0, -1.0, 1.0],
            Axis::Z => [1.0, 1.0, -1.0],
        };
        self.change(objects, &stretch(factors), around)
    }

    pub fn place(&mut self, object: u32, transform: Transform) -> Result<()> {
        let position = self.find(&[object])?[0];
        self.put(position, transform)
    }

    pub fn drop_to_bed(&mut self, objects: &[u32], together: bool) -> Result<()> {
        let positions = self.find(objects)?;
        // The lowest point of each group.
        let mut groups: BTreeMap<u32, f64> = BTreeMap::new();
        for position in &positions {
            let object = &self.scene.objects[*position];
            if let Some(group) = object.group.filter(|_| together) {
                let lowest = groups.entry(group).or_insert(f64::INFINITY);
                *lowest = lowest.min(object.bounds.min[2]);
            }
        }
        for position in positions {
            let object = &self.scene.objects[position];
            let group = object.group.and_then(|group| groups.get(&group));
            let down = *group.unwrap_or(&object.bounds.min[2]);
            let transform = moved(&object.transform, [0.0, 0.0, -down])?;
            self.put(position, transform)?;
        }
        Ok(())
    }

    pub fn centre(&mut self, objects: &[u32], at: [f64; 2]) -> Result<()> {
        usable_place(&at)?;
        let positions = self.find(objects)?;
        for plate in 0..self.scene.plates.len() {
            let here: Vec<usize> = positions
                .iter()
                .copied()
                .filter(|position| self.plate_of(self.scene.objects[*position].id) == plate)
                .collect();
            let boxes = here
                .iter()
                .map(|position| self.scene.objects[*position].bounds);
            let Some(all) = boxes.reduce(|a, b| a.with(&b)) else {
                continue;
            };
            let [x, y, _] = middle(&all);
            for position in here {
                let object = &self.scene.objects[position];
                let transform = moved(&object.transform, [at[0] - x, at[1] - y, 0.0])?;
                self.put(position, transform)?;
            }
        }
        Ok(())
    }

    pub fn arrange(&mut self, plate: &str, bed: [f64; 2], gap: f64, margin: f64) -> Result<()> {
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
        let plate = self.find_plate(plate)?;
        let positions = self.find(&self.scene.plates[plate].objects.clone())?;
        let (mut x, mut y, mut row) = (margin, margin, 0.0);
        for position in positions {
            let object = &self.scene.objects[position];
            let [width, depth, _] = object.bounds.size();
            if x + width + margin > bed[0] {
                (x, y, row) = (margin, y + row + gap, 0.0);
            }
            need(
                x + width + margin <= bed[0] && y + depth + margin <= bed[1],
                "The objects don't all fit on the bed with that much space around them.",
            )?;
            let [left, front, bottom] = object.bounds.min;
            let transform = moved(&object.transform, [x - left, y - front, -bottom])?;
            self.put(position, transform)?;
            x += width + gap;
            row = depth.max(row);
        }
        Ok(())
    }
}
