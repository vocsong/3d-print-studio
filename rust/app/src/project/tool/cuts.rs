//! Cutting a part in two, drilling it, cutting openings in it, and putting a base under it.

use super::{Context, Form, part::tidy};
use crate::{
    project::boxes::{FAR, LENGTHS, choice, direction, length, number, numbers},
    view::{Hit, Mark},
};
use eframe::egui::Ui;
use std::slice;
use studio_edit::{Edit, LONGEST_CUT, SHORTEST, Side};
use studio_mesh::Bounds;
use studio_scene::Object;

/// Cuts start a little outside the part, so no thin skin is left on it.
const PAST: f64 = 0.01;

fn middle(bounds: &Bounds) -> [f64; 3] {
    std::array::from_fn(|axis| f64::midpoint(bounds.min[axis], bounds.max[axis]))
}

/// The middle of the top.
pub fn on_top(bounds: &Bounds) -> [f64; 3] {
    let [x, y, _] = middle(bounds);
    [x, y, bounds.max[2]]
}

pub struct Cut {
    object: u32,
    /// The axis it's square to, or `None` if it's tilted.
    axis: Option<usize>,
    point: [f64; 3],
    /// Only for a tilted cut.
    facing: [f64; 3],
    keep: Side,
}

impl Cut {
    pub fn new(object: &Object<i64>) -> Self {
        Self {
            object: object.id,
            axis: Some(2),
            point: middle(&object.bounds).map(tidy),
            facing: [0.0, 0.0, 1.0],
            keep: Side::Both,
        }
    }

    fn direction(&self) -> [f64; 3] {
        self.axis.map_or(self.facing, |axis| {
            let mut direction = [0.0; 3];
            direction[axis] = 1.0;
            direction
        })
    }
}

impl Form for Cut {
    fn title(&self) -> &str {
        "Cut in two"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        let Some(object) = context.object(self.object) else {
            return;
        };
        let before = self.direction();
        let ways = [
            (Some(0), "Width"),
            (Some(1), "Depth"),
            (Some(2), "Height"),
            (None, "Tilted"),
        ];
        choice(ui, "Across", &mut self.axis, ways);
        let sides = if let Some(axis) = self.axis {
            let start = object.bounds.min[axis];
            let mut from = tidy(self.point[axis] - start);
            let (name, sides) = [
                ("From the left", ["Right", "Left"]),
                ("From the front", ["Back", "Front"]),
                ("From the bottom", ["Top", "Bottom"]),
            ][axis];
            let size = object.bounds.size()[axis];
            number(ui, name, " mm", 0.0..=size, 0.1, &mut from);
            self.point[axis] = start + from;
            sides
        } else {
            if self.facing != before {
                // It starts out where the last one was.
                self.facing = before;
            }
            numbers(ui, "Through", "mm", FAR, 0.1, &mut self.point);
            direction(ui, "Facing", &mut self.facing);
            ["In front", "Behind"]
        };
        let sides = [
            (Side::Both, "Both"),
            (Side::Front, sides[0]),
            (Side::Back, sides[1]),
        ];
        choice(ui, "Keep", &mut self.keep, sides);
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        Ok(Edit::Cut {
            object: self.object,
            point: self.point,
            direction: self.direction(),
            keep: self.keep,
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        Some("Click the part where the cut should go.")
    }

    fn click(&mut self, hit: &Hit, _: &Context<'_>) {
        match self.axis {
            Some(axis) => self.point[axis] = tidy(hit.point[axis]),
            None => self.point = hit.point.map(tidy),
        }
    }

    fn marks(&self, context: &Context<'_>) -> Vec<Mark> {
        let object = context.object(self.object);
        let slice = object.and_then(|o| Mark::slice(&o.bounds, self.point, self.direction()));
        slice.into_iter().collect()
    }
}

pub struct Drill {
    object: u32,
    start: [f64; 3],
    direction: [f64; 3],
    diameter: f64,
    depth: f64,
    through: bool,
}

/// How far it is from `start` to the far end of the box.
fn reach(bounds: &Bounds, start: [f64; 3], direction: [f64; 3]) -> f64 {
    let far = (0..3).map(|axis| {
        let ends = [bounds.min[axis], bounds.max[axis]];
        let along = ends.map(|end| (end - start[axis]) * direction[axis]);
        along[0].max(along[1])
    });
    far.sum()
}

impl Drill {
    pub fn new(object: &Object<i64>) -> Self {
        Self {
            object: object.id,
            start: on_top(&object.bounds).map(tidy),
            direction: [0.0, 0.0, -1.0],
            diameter: 4.0,
            depth: 10.0,
            through: true,
        }
    }

    /// Where it starts and ends, and the way it goes.
    fn path(&self, context: &Context<'_>) -> Option<([f64; 3], [f64; 3], f64)> {
        let object = context.object(self.object)?;
        let length = self.direction.iter().map(|part| part * part).sum::<f64>();
        let way = self.direction.map(|part| part / length.sqrt());
        let depth = if self.through {
            reach(&object.bounds, self.start, way)
        } else {
            self.depth
        };
        (length > 1e-12).then_some((self.start, way, depth))
    }
}

fn along(start: [f64; 3], way: [f64; 3], distance: f64) -> [f64; 3] {
    std::array::from_fn(|axis| start[axis] + way[axis] * distance)
}

impl Form for Drill {
    fn title(&self) -> &str {
        "Drill a hole"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        numbers(ui, "Position", "mm", FAR, 0.1, &mut self.start);
        direction(ui, "Direction", &mut self.direction);
        length(ui, "Diameter", &mut self.diameter);
        ui.checkbox(&mut self.through, "All the way through");
        if !self.through {
            length(ui, "Depth", &mut self.depth);
        }
    }

    fn edit(&self, context: &Context<'_>) -> Result<Edit, String> {
        let (start, way, depth) = self.path(context).ok_or("The hole needs a direction.")?;
        let depth = depth + if self.through { 2.0 * PAST } else { PAST };
        if depth > LONGEST_CUT {
            return Err("The other side is too far. A hole can be 10,000 mm deep.".to_owned());
        }
        Ok(Edit::Drill {
            object: self.object,
            start: along(start, way, -PAST),
            direction: way,
            diameter: self.diameter,
            // It can start beyond the part. Then there's nothing to drill, and it says so.
            depth: depth.max(SHORTEST),
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        Some("Click the part where the hole should go.")
    }

    fn click(&mut self, hit: &Hit, _: &Context<'_>) {
        self.start = hit.point.map(tidy);
        self.direction = hit.facing.map(|part| tidy(-part));
    }

    fn marks(&self, context: &Context<'_>) -> Vec<Mark> {
        let Some((start, way, depth)) = self.path(context) else {
            return Vec::new();
        };
        let end = along(start, way, depth.max(0.0));
        vec![
            Mark::circle(start, way, self.diameter),
            Mark::circle(end, way, self.diameter),
            Mark::line(start, end),
        ]
    }
}

pub struct Opening {
    object: u32,
    corner: [f64; 3],
    size: [f64; 3],
}

impl Opening {
    pub fn new(object: &Object<i64>) -> Self {
        let size = object.bounds.size().map(|side| tidy(side / 2.0));
        let mut opening = Self {
            object: object.id,
            corner: [0.0; 3],
            size,
        };
        opening.put(on_top(&object.bounds), [0.0, 0.0, 1.0]);
        opening
    }

    /// Puts it in the part, from this place on the surface.
    fn put(&mut self, point: [f64; 3], facing: [f64; 3]) {
        let steepest = |a: &usize, b: &usize| facing[*a].abs().total_cmp(&facing[*b].abs());
        let into = (0..3).max_by(steepest).unwrap_or(2);
        self.corner = std::array::from_fn(|axis| {
            tidy(match axis {
                _ if axis != into => point[axis] - self.size[axis] / 2.0,
                _ if facing[axis] > 0.0 => point[axis] - self.size[axis],
                _ => point[axis],
            })
        });
    }

    fn bounds(&self) -> Bounds {
        Bounds {
            min: self.corner,
            max: std::array::from_fn(|axis| self.corner[axis] + self.size[axis]),
        }
    }
}

impl Form for Opening {
    fn title(&self) -> &str {
        "Cut an opening"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        numbers(ui, "Corner", "mm", FAR, 0.1, &mut self.corner);
        numbers(ui, "Size", "mm", LENGTHS, 0.1, &mut self.size);
    }

    fn edit(&self, context: &Context<'_>) -> Result<Edit, String> {
        let object = context.object(self.object).ok_or("The part is gone.")?;
        let (mut opening, part) = (self.bounds(), object.bounds);
        for axis in 0..3 {
            if (opening.min[axis] - part.min[axis]).abs() < PAST {
                opening.min[axis] = part.min[axis] - PAST;
            }
            if (opening.max[axis] - part.max[axis]).abs() < PAST {
                opening.max[axis] = part.max[axis] + PAST;
            }
        }
        Ok(Edit::CutBox {
            object: self.object,
            corner: opening.min,
            size: opening.size(),
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        Some("Click the part where the opening should go.")
    }

    fn click(&mut self, hit: &Hit, _: &Context<'_>) {
        self.put(hit.point, hit.facing);
    }

    fn marks(&self, _: &Context<'_>) -> Vec<Mark> {
        Mark::block(&self.bounds())
    }
}

pub struct Foot {
    object: u32,
    thickness: f64,
    margin: f64,
    sink: f64,
}

impl Foot {
    pub fn new(object: &Object<i64>) -> Self {
        Self {
            object: object.id,
            thickness: 2.0,
            margin: 5.0,
            sink: 0.2,
        }
    }
}

impl Form for Foot {
    fn title(&self) -> &str {
        "Add a base"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        ui.weak("Puts a plate under the part and stands it on the bed.");
        length(ui, "Thickness", &mut self.thickness);
        let margin = &mut self.margin;
        number(ui, "Sticks out by", " mm", 0.0..=100.0, 0.1, margin);
        let sink = &mut self.sink;
        number(ui, "Reaches in by", " mm", 0.001..=5.0, 0.01, sink);
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        Ok(Edit::Several {
            edits: vec![
                Edit::AddBase {
                    object: self.object,
                    thickness: self.thickness,
                    margin: self.margin,
                    sink: self.sink,
                },
                Edit::DropToBed {
                    objects: vec![self.object],
                    together: false,
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hole_all_the_way_through_ends_at_the_far_side() {
        let part = Bounds {
            min: [0.0, 0.0, 0.0],
            max: [10.0, 20.0, 30.0],
        };
        assert_eq!(reach(&part, [5.0, 5.0, 30.0], [0.0, 0.0, -1.0]), 30.0);
        assert_eq!(reach(&part, [0.0, 5.0, 3.0], [1.0, 0.0, 0.0]), 10.0);
        // From one corner to the opposite one.
        let way = [10.0, 20.0, 30.0].map(|side| side / 1400f64.sqrt());
        assert!((reach(&part, [0.0; 3], way) - 1400f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn an_opening_goes_in_from_the_surface_that_was_clicked() {
        let mut opening = Opening {
            object: 1,
            corner: [0.0; 3],
            size: [4.0, 6.0, 8.0],
        };
        for (facing, corner) in [
            ([0.0, 0.0, 1.0], [8.0, 17.0, 22.0]),
            ([0.0, 0.1, -0.9], [8.0, 17.0, 30.0]),
            ([1.0, 0.0, 0.0], [6.0, 17.0, 26.0]),
            ([0.0, -1.0, 0.0], [8.0, 20.0, 26.0]),
        ] {
            opening.put([10.0, 20.0, 30.0], facing);
            assert_eq!(opening.corner, corner, "{facing:?}");
        }
    }
}
