//! Mending meshes, taking them apart, and combining them.

use super::{Context, Form};
use crate::{
    engine::Working,
    project::{boxes::number, short},
    text::count,
    view::{Hit, Mark},
};
use eframe::egui::{ComboBox, ScrollArea, Ui};
use std::{collections::BTreeSet, slice};
use studio_edit::{Edit, How};
use studio_mesh::{Bounds, MAX_OBJECTS, Mesh, Transform};
use studio_scene::Object;

pub struct Split {
    object: u32,
}

impl Split {
    pub fn new(object: &Object<i64>) -> Self {
        Self { object: object.id }
    }
}

impl Form for Split {
    fn title(&self) -> &str {
        "Split into pieces"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        ui.weak("Each piece that doesn't touch the others becomes a part of its own.");
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        Ok(Edit::Split {
            object: self.object,
        })
    }
}

/// One of the separate pieces in a mesh.
struct Piece {
    /// Its number in [`Mesh::bodies`].
    number: u32,
    bounds: Bounds,
    triangles: usize,
}

/// The pieces, largest first, and which of them each triangle belongs to.
struct Found {
    pieces: Vec<Piece>,
    owners: Vec<u32>,
}

fn find_pieces(mesh: &Mesh, transform: &Transform) -> Result<Found, String> {
    let mut owners = vec![0; mesh.triangles().len()];
    let mut pieces = Vec::new();
    for (number, triangles) in mesh.bodies().into_iter().enumerate() {
        for triangle in &triangles {
            owners[*triangle as usize] = number as u32;
        }
        let part = mesh.only(&triangles);
        let bounds = part.and_then(|part| part.placed_bounds(transform));
        pieces.push(Piece {
            number: number as u32,
            bounds: bounds.map_err(|error| error.to_string())?,
            triangles: triangles.len(),
        });
    }
    let space = |piece: &Piece| piece.bounds.size().iter().product::<f64>();
    pieces.sort_by(|a, b| space(b).total_cmp(&space(a)));
    Ok(Found { pieces, owners })
}

pub struct Pieces {
    object: u32,
    looking: Option<Working<Found>>,
    found: Option<Result<Found, String>>,
    removed: BTreeSet<u32>,
}

impl Pieces {
    pub fn new(object: &Object<i64>) -> Self {
        Self {
            object: object.id,
            looking: None,
            found: None,
            removed: BTreeSet::new(),
        }
    }

    fn look(&mut self, context: &Context<'_>) {
        if self.found.is_some() {
            return;
        }
        if let Some(answer) = self.looking.as_ref().and_then(Working::answer) {
            self.found = Some(answer);
            self.looking = None;
        } else if self.looking.is_none()
            && let Some(object) = context.object(self.object)
            && let Some(mesh) = context.shapes.meshes.get(&object.mesh)
        {
            let (mesh, transform) = (mesh.clone(), object.transform);
            self.looking = Some(context.engine.work(false, move |_, _| {
                find_pieces(&mesh, &transform).map_err(studio_core::Error::Job)
            }));
        }
    }

    fn switch(&mut self, number: u32) {
        if !self.removed.remove(&number) {
            self.removed.insert(number);
        }
    }
}

impl Form for Pieces {
    fn title(&self) -> &str {
        "Remove pieces"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        self.look(context);
        let pieces = match &self.found {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Looking for pieces…");
                });
                return;
            }
            Some(Err(_)) => return,
            Some(Ok(found)) => &found.pieces,
        };
        ui.label(match pieces.len() {
            1 => "It's all one piece.".to_owned(),
            many => format!("{} separate pieces, largest first.", count(many)),
        });
        if pieces.len() == 1 {
            return;
        }
        let small = pieces.iter().skip(1).take(MAX_OBJECTS);
        let small: BTreeSet<_> = small.map(|piece| piece.number).collect();
        ui.horizontal(|ui| {
            if ui.button("Keep only the largest").clicked() {
                self.removed = small;
            }
            if ui.button("Keep all").clicked() {
                self.removed.clear();
            }
        });
        let mut switched = None;
        let list = ScrollArea::vertical().max_height(220.0);
        // There can be thousands, so only the rows in sight are drawn.
        const ROW: f32 = 26.0;
        ui.spacing_mut().interact_size.y = ROW;
        list.show_rows(ui, ROW, pieces.len(), |ui, rows| {
            ui.set_width(ui.available_width());
            for row in rows {
                let piece = &pieces[row];
                let mut kept = !self.removed.contains(&piece.number);
                let [x, y, z] = piece.bounds.size();
                let text = format!("{}: {x:.1} × {y:.1} × {z:.1} mm", row + 1);
                let row = ui.checkbox(&mut kept, text);
                let triangles = count(piece.triangles);
                if row
                    .on_hover_text(format!("{triangles} triangles"))
                    .clicked()
                {
                    switched = Some(piece.number);
                }
            }
        });
        if let Some(number) = switched {
            self.switch(number);
        }
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        match &self.found {
            None => return Err("Looking for pieces first.".to_owned()),
            Some(Err(problem)) => return Err(problem.clone()),
            Some(Ok(found)) if found.pieces.len() == 1 => {
                return Err("There's nothing to remove.".to_owned());
            }
            Some(Ok(_)) => {}
        }
        match self.removed.len() {
            0 => Err("Untick the pieces you don't want.".to_owned()),
            many if many > MAX_OBJECTS => {
                Err("Up to 128 pieces can go at once. Repair can remove small ones.".to_owned())
            }
            _ => Ok(Edit::RemovePieces {
                object: self.object,
                pieces: self.removed.iter().copied().collect(),
            }),
        }
    }

    fn click_hint(&self) -> Option<&'static str> {
        Some("Click a piece to remove it or keep it.")
    }

    fn click(&mut self, hit: &Hit, _: &Context<'_>) {
        if hit.object == self.object
            && let Some(Ok(found)) = &self.found
            && let Some(number) = found.owners.get(hit.triangle as usize)
        {
            self.switch(*number);
        }
    }

    fn marks(&self, _: &Context<'_>) -> Vec<Mark> {
        let Some(Ok(found)) = &self.found else {
            return Vec::new();
        };
        let removed = found.pieces.iter();
        let removed = removed.filter(|piece| self.removed.contains(&piece.number));
        removed
            .take(40)
            .flat_map(|piece| Mark::block(&piece.bounds))
            .collect()
    }
}

/// Combines several objects into the first one.
pub struct Together {
    objects: Vec<u32>,
    how: How,
    keep_others: bool,
}

impl Together {
    pub fn new(objects: Vec<u32>, how: How) -> Self {
        Self {
            objects,
            how,
            keep_others: false,
        }
    }
}

impl Form for Together {
    fn title(&self) -> &str {
        match self.how {
            How::Join => "Join parts",
            How::Subtract => "Cut one out of another",
            How::Overlap => "Keep only the overlap",
        }
    }

    fn objects(&self) -> &[u32] {
        &self.objects
    }

    fn show(&mut self, ui: &mut Ui, context: &Context<'_>) {
        let name = |id: u32| {
            let object = context.object(id);
            object.map_or_else(String::new, |object| short(&object.name, 28))
        };
        let mut first = 0;
        let title = match self.how {
            How::Subtract => "Cut from",
            How::Join | How::Overlap => "Name and filament of",
        };
        let title = ui.small(title);
        ComboBox::from_id_salt("main part")
            .selected_text(name(self.objects[0]))
            .width(ui.available_width() - 8.0)
            .show_ui(ui, |ui| {
                for (position, id) in self.objects.iter().enumerate() {
                    ui.selectable_value(&mut first, position, name(*id));
                }
            })
            .response
            .labelled_by(title.id);
        self.objects.swap(0, first);
        ui.checkbox(&mut self.keep_others, "Keep the other parts too");
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        if self.objects.len() > 8 {
            return Err("Up to eight parts can be combined at once.".to_owned());
        }
        Ok(Edit::Combine {
            how: self.how,
            objects: self.objects.clone(),
            keep_tools: self.keep_others,
        })
    }
}

pub struct Fix {
    object: u32,
    fix_normals: bool,
    fill_small_holes: bool,
    smallest_piece: usize,
}

impl Fix {
    pub fn new(object: &Object<i64>) -> Self {
        Self {
            object: object.id,
            fix_normals: true,
            fill_small_holes: true,
            smallest_piece: 1,
        }
    }
}

impl Form for Fix {
    fn title(&self) -> &str {
        "Repair"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        ui.weak("Removes empty and repeated triangles, and what you pick here.");
        ui.checkbox(&mut self.fix_normals, "Turn faces the right way");
        ui.checkbox(&mut self.fill_small_holes, "Fill holes with 3 or 4 sides");
        let name = "Smallest piece, in triangles";
        number(ui, name, "", 1..=1000, 0.5, &mut self.smallest_piece);
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        Ok(Edit::Repair {
            object: self.object,
            fix_normals: self.fix_normals,
            fill_small_holes: self.fill_small_holes,
            smallest_piece: self.smallest_piece,
        })
    }
}

pub struct Simplify {
    object: u32,
    tolerance: f64,
}

impl Simplify {
    pub fn new(object: &Object<i64>) -> Self {
        Self {
            object: object.id,
            tolerance: 0.02,
        }
    }
}

impl Form for Simplify {
    fn title(&self) -> &str {
        "Simplify"
    }

    fn objects(&self) -> &[u32] {
        slice::from_ref(&self.object)
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        ui.weak("Uses fewer triangles. The surface moves by less than this.");
        let name = "Difference";
        number(ui, name, " mm", 0.0001..=2.0, 0.002, &mut self.tolerance);
    }

    fn edit(&self, _: &Context<'_>) -> Result<Edit, String> {
        Ok(Edit::Simplify {
            object: self.object,
            tolerance: self.tolerance,
        })
    }
}
