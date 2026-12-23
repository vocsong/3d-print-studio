//! Parts made from dimensions: new ones, and changes to old ones.

use super::{Context, Form};
use crate::{
    project::{
        BED, GAP, MARGIN,
        boxes::{FAR, choice, direction, length, number, numbers},
        find_plate, on_plate,
    },
    theme,
    view::Hit,
};
use eframe::egui::Ui;
use studio_edit::Edit;
use studio_scene::{Base, EdgeKind, Edges, Holes, MAX_HOLE_PATTERNS, Object, Recipe};

pub struct Part {
    /// The part to change, or `None` for a new one.
    object: Option<u32>,
    recipe: Recipe,
}

/// The free spot nearest to the middle of the bed, for something this wide and deep. Gives back
/// its front left corner.
pub fn free_place(context: &Context<'_>, [width, depth]: [f64; 2]) -> [f64; 2] {
    const STEP: f64 = 8.0;
    let plate = find_plate(context.scene, context.plate);
    let others: Vec<_> = on_plate(context.scene, plate).map(|o| o.bounds).collect();
    let free = |[x, y]: &[f64; 2]| {
        others.iter().all(|other| {
            let ([left, front, _], [right, back, _]) = (other.min, other.max);
            *x >= right + GAP
                || x + width + GAP <= left
                || *y >= back + GAP
                || y + depth + GAP <= front
        })
    };
    let middle = [(BED - width) / 2.0, (BED - depth) / 2.0];
    let steps = |size: f64| {
        let room = BED - 2.0 * MARGIN - size;
        (0..=(room / STEP).max(-1.0).floor() as i32).map(|step| MARGIN + f64::from(step) * STEP)
    };
    let spots = steps(width).flat_map(|x| steps(depth).map(move |y| [x, y]));
    let away = |[x, y]: &[f64; 2]| (x - middle[0]).hypot(y - middle[1]);
    let free = std::iter::once(middle).chain(spots).filter(free);
    free.min_by(|a, b| away(a).total_cmp(&away(b)))
        .unwrap_or(middle)
}

impl Part {
    pub fn new(base: Base) -> Self {
        Self {
            object: None,
            recipe: Recipe::new(base),
        }
    }

    /// `None` if the object wasn't made from dimensions.
    pub fn change(object: &Object<i64>) -> Option<Self> {
        Some(Self {
            object: Some(object.id),
            recipe: object.recipe.clone()?,
        })
    }
}

impl Form for Part {
    fn title(&self) -> &str {
        self.recipe.base.name()
    }

    fn objects(&self) -> &[u32] {
        self.object.as_slice()
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        show_base(ui, &mut self.recipe.base);
        let base = self.recipe.base;
        if let Base::Block { width, depth, .. } = base {
            show_edges(ui, &mut self.recipe.edges, width.min(depth));
        }
        if !matches!(base, Base::FitTest { .. }) {
            show_holes(ui, &mut self.recipe.holes, &base);
        }
    }

    fn edit(&self, context: &Context<'_>) -> Result<Edit, String> {
        self.recipe.check()?;
        let recipe = self.recipe.clone();
        Ok(match self.object {
            Some(object) => Edit::Reshape { object, recipe },
            None => {
                let [min, max] = recipe.base.footprint();
                let corner = free_place(context, [max[0] - min[0], max[1] - min[1]]);
                Edit::Create {
                    recipe,
                    name: None,
                    at: [corner[0] - min[0], corner[1] - min[1], 0.0],
                    plate: context.plate.to_owned(),
                }
            }
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        let placed = self.object.is_some() && !self.recipe.holes.is_empty();
        placed.then_some("Click the part where the last hole should go.")
    }

    fn click(&mut self, hit: &Hit, context: &Context<'_>) {
        let object = self.object.and_then(|object| context.object(object));
        let (Some(object), Some(holes)) = (object, self.recipe.holes.last_mut()) else {
            return;
        };
        // Holes are measured on the part itself, wherever it stands.
        holes.start = object.transform.undo(hit.point).map(tidy);
        let into = hit.facing.map(|part| -part);
        let into = object.transform.undo_direction(into);
        let length = into.iter().map(|part| part * part).sum::<f64>().sqrt();
        holes.direction = into.map(|part| tidy(part / length));
    }
}

/// Boxes show three decimals, so nobody needs more from a click.
pub fn tidy(value: f64) -> f64 {
    // Adding zero turns -0 into 0.
    (value * 1000.0).round() / 1000.0 + 0.0
}

fn show_base(ui: &mut Ui, base: &mut Base) {
    match base {
        Base::Block {
            width,
            depth,
            height,
        } => {
            length(ui, "Width", width);
            length(ui, "Depth", depth);
            length(ui, "Height", height);
        }
        Base::Cylinder { diameter, height } => {
            length(ui, "Diameter", diameter);
            length(ui, "Height", height);
        }
        Base::Sphere { diameter } => length(ui, "Diameter", diameter),
        Base::OpenBox {
            width,
            depth,
            height,
            wall,
        } => {
            length(ui, "Width", width);
            length(ui, "Depth", depth);
            length(ui, "Height", height);
            length(ui, "Wall", wall);
        }
        Base::Tray {
            width,
            depth,
            height,
            wall,
            dividers,
        } => {
            length(ui, "Width", width);
            length(ui, "Depth", depth);
            length(ui, "Height", height);
            length(ui, "Wall", wall);
            number(ui, "Dividers", "", 0..=8, 0.05, dividers);
        }
        Base::Bracket {
            width,
            depth,
            height,
            wall,
            hole,
        } => {
            length(ui, "Width", width);
            length(ui, "Depth", depth);
            length(ui, "Height", height);
            length(ui, "Thickness", wall);
            length(ui, "Hole", hole);
        }
        Base::Spacer {
            diameter,
            hole,
            height,
        } => {
            length(ui, "Diameter", diameter);
            length(ui, "Hole", hole);
            length(ui, "Height", height);
        }
        Base::MountingPlate {
            width,
            depth,
            height,
            hole,
            inset,
        }
        | Base::Label {
            width,
            depth,
            height,
            hole,
            inset,
        } => {
            length(ui, "Width", width);
            length(ui, "Depth", depth);
            length(ui, "Thickness", height);
            length(ui, "Hole", hole);
            length(ui, "Hole from the edge", inset);
        }
        Base::FitTest { peg, clearance } => {
            ui.weak("A peg and a ring, to find out how much room your printer needs for a fit.");
            number(ui, "Peg", " mm", 4.0..=10.0, 0.05, peg);
            number(ui, "Room around it", " mm", 0.0..=2.0, 0.01, clearance);
            // Dragging leaves tiny fractions.
            for size in [peg, clearance] {
                *size = (*size * 100.0).round() / 100.0;
            }
        }
    }
}

fn show_edges(ui: &mut Ui, edges: &mut Option<Edges>, narrowest: f64) {
    let mut kind = edges.map(|edges| edges.kind);
    let before = kind;
    let kinds = [
        (None, "Sharp"),
        (Some(EdgeKind::Round), "Round"),
        (Some(EdgeKind::Bevel), "Bevelled"),
    ];
    choice(ui, "Corners", &mut kind, kinds);
    if kind != before {
        let size = edges.map_or((narrowest * 0.1).min(3.0), |edges| edges.size);
        *edges = kind.map(|kind| Edges { kind, size });
    }
    if let Some(edges) = edges {
        length(ui, "Corner size", &mut edges.size);
    }
}

fn show_holes(ui: &mut Ui, holes: &mut Vec<Holes>, base: &Base) {
    let mut removed = None;
    for (number, holes) in holes.iter_mut().enumerate() {
        let name = format!("Hole {}", number + 1);
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong(&name);
            if theme::named_button(ui, "Remove", &format!("Remove hole {}", number + 1)) {
                removed = Some(number);
            }
        });
        show_hole(ui, &name, holes);
    }
    if let Some(number) = removed {
        holes.remove(number);
    }
    if holes.len() < MAX_HOLE_PATTERNS && ui.button("Add a hole").clicked() {
        let [min, max] = base.footprint();
        let height = base.height();
        holes.push(Holes {
            start: [
                f64::midpoint(min[0], max[0]),
                f64::midpoint(min[1], max[1]),
                height,
            ],
            direction: [0.0, 0.0, -1.0],
            diameter: 4.0,
            depth: height,
            count: 1,
            step: [10.0, 0.0, 0.0],
        });
    }
}

fn show_hole(ui: &mut Ui, name: &str, holes: &mut Holes) {
    numbers(
        ui,
        &format!("{name} position"),
        "mm",
        FAR,
        0.1,
        &mut holes.start,
    );
    direction(ui, &format!("{name} direction"), &mut holes.direction);
    length(ui, &format!("{name} diameter"), &mut holes.diameter);
    length(ui, &format!("{name} depth"), &mut holes.depth);
    let count = format!("{name} repeats");
    number(ui, &count, "", 1..=16, 0.05, &mut holes.count);
    if holes.count > 1 {
        let step = format!("{name} spacing");
        numbers(ui, &step, "mm", FAR, 0.1, &mut holes.step);
    }
}
