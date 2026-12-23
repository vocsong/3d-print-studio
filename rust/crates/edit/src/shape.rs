//! Edits that change an object's shape, or make a new one.

use crate::{
    EditError, Editor, How, LONGEST, LONGEST_CUT, Result, SHORTEST, Side,
    build::{block, build, join, mesh_of, overlap, removed_something, rod, subtract},
    letters::{Rows, blocks},
    need, number_within,
    patch::carry_on,
    usable_place,
};
use std::sync::Arc;
use studio_manifold::Solid;
use studio_mesh::{Combine, Keep, MAX_OBJECTS, Mesh, Repair, Role, Transform, clean_name};
use studio_scene::{Holes, LostPaint, Object, Recipe};

/// The smallest volume that counts as touching, in cubic millimetres.
const TOUCHING: f64 = 1e-10;

/// A new shape for an object.
struct Shape {
    mesh: Mesh,
    solid: Option<studio_cad::Solid>,
    recipe: Option<Recipe>,
}

impl From<Mesh> for Shape {
    fn from(mesh: Mesh) -> Self {
        Self {
            mesh,
            solid: None,
            recipe: None,
        }
    }
}

/// Where each triangle came from, and whether it was turned around.
type Kept = [(u32, bool)];

fn paint_was_lost(triangles: usize) -> String {
    format!("Paint on {triangles} triangles was lost, because the shape under it changed.")
}

/// One of the objects that an object is divided into.
struct Part {
    mesh: Mesh,
    /// `None` if its triangles are new, so paint can't follow.
    kept: Option<Vec<(u32, bool)>>,
}

fn usable_length(value: f64) -> Result<()> {
    need(
        number_within(value, SHORTEST, LONGEST),
        "Sizes must be between 0.02 and 10,000 mm.",
    )
}

fn usable_cut(value: f64) -> Result<()> {
    need(
        number_within(value, SHORTEST, LONGEST_CUT),
        "Cuts must be between 0.02 and 10,000 mm.",
    )
}

impl<F: Clone> Editor<'_, F> {
    fn world(&mut self, position: usize) -> Result<Mesh> {
        let object = &self.scene.objects[position];
        let transform = object.transform;
        let mesh = self.workshop.mesh(&object.mesh.clone())?;
        Ok(mesh.placed(&transform)?)
    }

    fn only(&self, object: u32) -> Result<usize> {
        Ok(self.find(&[object])?[0])
    }

    /// Gives an object a new shape. Paint can't follow, so it's counted as lost.
    fn replace(&mut self, position: usize, shape: Shape, transform: Transform) -> Result<()> {
        let old = self.scene.objects[position].mesh.clone();
        let same = *self.workshop.mesh(&old)? == shape.mesh;
        if !same {
            let object = &mut self.scene.objects[position];
            let lost = LostPaint {
                filaments: object.face_filaments.len(),
                colours: object.corner_colours.len(),
                vendor: object.vendor_paint.len(),
            };
            if !lost.is_empty() {
                self.notes.push(paint_was_lost(lost.total()));
                object.lost_paint = object.lost_paint.and(lost);
                object.face_filaments.clear();
                object.corner_colours.clear();
                object.vendor_paint.clear();
            }
            if object.texture.take().is_some() {
                self.notes.push("The picture on it was lost.".to_owned());
            }
            if object.solid.is_some() && shape.solid.is_none() {
                let note =
                    "It's a mesh from now on, not an exact CAD shape. Undo brings that back.";
                self.notes.push(note.to_owned());
            }
            if object.recipe.is_some() && shape.recipe.is_none() {
                let note =
                    "Its dimensions can't be changed any more after this. Undo brings them back.";
                self.notes.push(note.to_owned());
            }
        }
        self.store(position, shape, transform)
    }

    fn store(&mut self, position: usize, shape: Shape, transform: Transform) -> Result<()> {
        let report = shape.mesh.report();
        let bounds = shape.mesh.placed_bounds(&transform)?;
        let solid = shape.solid.map(|solid| self.workshop.add_solid(&solid));
        let solid = solid.transpose()?;
        let mesh = self.workshop.add_mesh(shape.mesh)?;
        let object = &mut self.scene.objects[position];
        object.mesh = mesh;
        object.solid = solid;
        object.recipe = shape.recipe;
        object.report = report;
        object.bounds = bounds;
        object.transform = transform;
        Ok(())
    }

    fn add_object(
        &mut self,
        name: &str,
        shape: Shape,
        transform: Transform,
        plate: &str,
    ) -> Result<()> {
        need(
            self.scene.objects.len() < MAX_OBJECTS,
            "A project can have up to 128 objects.",
        )?;
        let plate = self.find_plate(plate)?;
        let id = self.new_id();
        let report = shape.mesh.report();
        let bounds = shape.mesh.placed_bounds(&transform)?;
        let mesh = self.workshop.add_mesh(shape.mesh)?;
        self.scene.objects.push(Object {
            id,
            name: clean_name(Some(name), "Part"),
            transform,
            mesh,
            solid: None,
            report,
            bounds,
            role: Role::Model,
            printable: true,
            filament: None,
            colour: None,
            face_filaments: Default::default(),
            corner_colours: Default::default(),
            vendor_paint: Default::default(),
            vendor_role: None,
            lost_paint: LostPaint::default(),
            recipe: shape.recipe,
            texture: None,
            group: None,
            import: None,
            source: None,
        });
        self.scene.plates[plate].objects.push(id);
        Ok(())
    }

    /// Turns one object into several. The first keeps its number, and the rest go beside it.
    fn divide(&mut self, position: usize, parts: Vec<Part>, transform: Transform) -> Result<()> {
        need(
            self.scene.objects.len() + parts.len() <= MAX_OBJECTS + 1,
            "A project can have up to 128 objects.",
        )?;
        let original = self.scene.objects[position].clone();
        let plate = self.plate_of(original.id);
        for (number, Part { mesh, kept }) in parts.into_iter().enumerate() {
            let position = if number == 0 {
                position
            } else {
                let mut part = original.clone();
                part.id = self.new_id();
                part.name =
                    clean_name(Some(&format!("{} ({})", original.name, number + 1)), "Part");
                part.source = None;
                self.scene.plates[plate].objects.push(part.id);
                self.scene.objects.push(part);
                self.scene.objects.len() - 1
            };
            match kept {
                None => self.replace(position, mesh.into(), transform)?,
                Some(kept) => {
                    self.keep_paint(position, &kept, &mesh)?;
                    self.store(position, mesh.into(), transform)?;
                }
            }
        }
        Ok(())
    }

    /// Moves the paint and picture along to the triangles that are left. The ones in `mesh` after
    /// those are new. They have no paint, and carry on the picture next to them.
    fn keep_paint(&mut self, position: usize, kept: &Kept, mesh: &Mesh) -> Result<()> {
        let object = &mut self.scene.objects[position];
        let new = |old: &dyn Fn(u32) -> bool| -> Vec<(u32, u32, bool)> {
            let kept = kept.iter().enumerate();
            kept.filter(|(_, (from, _))| old(*from))
                .map(|(to, (from, turned))| (to as u32, *from, *turned))
                .collect()
        };
        object.face_filaments = new(&|face| object.face_filaments.contains_key(&face))
            .into_iter()
            .map(|(to, from, _)| (to, object.face_filaments[&from]))
            .collect();
        object.vendor_paint = new(&|face| object.vendor_paint.contains_key(&face))
            .into_iter()
            .map(|(to, from, _)| (to, object.vendor_paint[&from].clone()))
            .collect();
        object.corner_colours = new(&|face| object.corner_colours.contains_key(&face))
            .into_iter()
            .map(|(to, from, turned)| {
                let [a, b, c] = object.corner_colours[&from];
                (to, if turned { [c, b, a] } else { [a, b, c] })
            })
            .collect();
        if let Some(texture) = object.texture.clone() {
            const CORNER: usize = 8;
            let old = self.workshop.bytes(&texture.corners)?;
            let triangles = mesh.triangles();
            let mut corners = Vec::with_capacity(triangles.len() * 3 * CORNER);
            for (from, turned) in kept {
                let start = *from as usize * 3 * CORNER;
                let triangle = old.get(start..start + 3 * CORNER);
                let triangle = triangle.ok_or_else(|| EditError::new("The picture is damaged."))?;
                let mut places: Vec<&[u8]> = triangle.chunks(CORNER).collect();
                if *turned {
                    places.reverse();
                }
                corners.extend(places.concat());
            }
            if triangles.len() > kept.len() {
                let numbers = corners.as_chunks::<4>().0.iter();
                let numbers: Vec<f32> = numbers.map(|bytes| f32::from_le_bytes(*bytes)).collect();
                let mut places = numbers.as_chunks::<2>().0.to_vec();
                carry_on(mesh, &mut places);
                let new = places[kept.len() * 3..].as_flattened();
                corners.extend(new.iter().flat_map(|number| number.to_le_bytes()));
            }
            let corners = self.workshop.add_bytes(corners)?;
            if let Some(texture) = &mut self.scene.objects[position].texture {
                texture.corners = corners;
            }
        }
        Ok(())
    }

    pub fn create(
        &mut self,
        recipe: &Recipe,
        name: Option<&str>,
        at: [f64; 3],
        plate: &str,
    ) -> Result<()> {
        usable_place(&at)?;
        let shape = Shape {
            mesh: build(recipe)?,
            solid: None,
            recipe: Some(recipe.clone()),
        };
        let name = name.unwrap_or_else(|| recipe.base.name());
        self.add_object(name, shape, moved_to(at)?, plate)
    }

    pub fn reshape(&mut self, object: u32, recipe: &Recipe) -> Result<()> {
        let position = self.only(object)?;
        let object = &self.scene.objects[position];
        need(
            object.recipe.is_some(),
            "Only parts made here from dimensions can be changed this way.",
        )?;
        let transform = object.transform;
        let shape = Shape {
            mesh: build(recipe)?,
            solid: None,
            recipe: Some(recipe.clone()),
        };
        self.replace(position, shape, transform)
    }

    pub fn cut(
        &mut self,
        object: u32,
        point: [f64; 3],
        direction: [f64; 3],
        keep: Side,
    ) -> Result<()> {
        let position = self.only(object)?;
        let keep = match keep {
            Side::Front => Keep::Front,
            Side::Back => Keep::Back,
            Side::Both => Keep::Both,
        };
        let parts = self.world(position)?.cut(point, direction, keep)?;
        let parts = parts.into_iter().map(|mesh| Part { mesh, kept: None });
        let parts = parts.collect();
        self.divide(position, parts, Transform::IDENTITY)
    }

    pub fn split(&mut self, object: u32) -> Result<()> {
        let position = self.only(object)?;
        let object = &self.scene.objects[position];
        let (file, transform) = (object.mesh.clone(), object.transform);
        let mesh = self.workshop.mesh(&file)?;
        let bodies = mesh.bodies();
        need(bodies.len() > 1, "It's all one piece.")?;
        need(
            bodies.len() <= MAX_OBJECTS,
            "It has more than 128 separate pieces.",
        )?;
        let part = |body: &Vec<u32>| -> Result<_> {
            let kept = body.iter().map(|triangle| (*triangle, false)).collect();
            Ok(Part {
                mesh: mesh.only(body)?,
                kept: Some(kept),
            })
        };
        let parts = bodies.iter().map(part).collect::<Result<_>>()?;
        self.divide(position, parts, transform)
    }

    pub fn remove_pieces(&mut self, object: u32, pieces: &[u32]) -> Result<()> {
        let position = self.only(object)?;
        let object = &self.scene.objects[position];
        let (file, transform) = (object.mesh.clone(), object.transform);
        let mesh = self.workshop.mesh(&file)?;
        let bodies = mesh.bodies();
        let mut chosen = pieces.to_vec();
        chosen.sort_unstable();
        chosen.dedup();
        need(
            !pieces.is_empty()
                && chosen.len() == pieces.len()
                && chosen.iter().all(|piece| (*piece as usize) < bodies.len()),
            "Pick the pieces to remove again.",
        )?;
        need(
            chosen.len() < bodies.len(),
            "That would remove everything. Delete the object instead.",
        )?;
        let left = bodies.iter().enumerate();
        let left = left.filter(|(number, _)| chosen.binary_search(&(*number as u32)).is_err());
        let mut left: Vec<u32> = left.flat_map(|(_, body)| body.iter().copied()).collect();
        // Triangles keep their order.
        left.sort_unstable();
        let kept: Vec<_> = left.iter().map(|triangle| (*triangle, false)).collect();
        let mesh = mesh.only(&left)?;
        self.keep_paint(position, &kept, &mesh)?;
        self.store(position, mesh.into(), transform)
    }

    pub fn combine(&mut self, how: How, objects: &[u32], keep_tools: bool) -> Result<()> {
        need(
            (2..=8).contains(&objects.len()),
            "Pick two to eight objects.",
        )?;
        let positions = self.find(objects)?;
        let plate = self.plate_of(objects[0]);
        need(
            objects.iter().all(|id| self.plate_of(*id) == plate),
            "The objects must be on the same plate.",
        )?;
        let usable = |object: &Object<F>| object.printable && object.role == Role::Model;
        need(
            positions
                .iter()
                .all(|position| usable(&self.scene.objects[*position])),
            "One of these isn't a part that prints.",
        )?;
        let meshes = positions.iter().map(|position| self.world(*position));
        let meshes = meshes.collect::<Result<Vec<_>>>()?;
        let how = match how {
            How::Join => Combine::Join,
            How::Subtract => Combine::Subtract,
            How::Overlap => Combine::Intersect,
        };
        let mesh = Mesh::combine(how, &meshes)?;
        let others: Vec<_> = positions[1..]
            .iter()
            .map(|position| self.scene.objects[*position].clone())
            .collect();
        self.replace(positions[0], mesh.into(), Transform::IDENTITY)?;
        let target = &mut self.scene.objects[positions[0]];
        let lost = others.iter().fold(LostPaint::default(), |lost, other| {
            lost.and(LostPaint {
                filaments: other.face_filaments.len(),
                colours: other.corner_colours.len(),
                vendor: other.vendor_paint.len(),
            })
        });
        if !lost.is_empty() {
            target.lost_paint = target.lost_paint.and(lost);
            self.notes.push(format!(
                "Paint on {} triangles of the other parts isn't on the result.",
                lost.total()
            ));
        }
        if others.iter().any(|other| other.filament != target.filament) {
            self.notes.push(format!(
                "All of it uses the filament of {} now.",
                target.name
            ));
        }
        if keep_tools {
            return Ok(());
        }
        self.delete(&objects[1..])
    }

    pub fn drill(
        &mut self,
        object: u32,
        start: [f64; 3],
        direction: [f64; 3],
        diameter: f64,
        depth: f64,
    ) -> Result<()> {
        usable_place(&start)?;
        usable_place(&direction)?;
        usable_length(diameter)?;
        usable_cut(depth)?;
        need(
            direction.iter().any(|part| part.abs() > 1e-8),
            "The hole needs a direction.",
        )?;
        let position = self.only(object)?;
        let object = &self.scene.objects[position];
        let transform = object.transform;
        let on_part = transform.uniform_scale().map(|scale| {
            let (start, direction) = (transform.undo(start), transform.undo_direction(direction));
            (start, direction, diameter / scale, depth / scale)
        });

        // An exact shape stays exact.
        if let Some(file) = object.solid.clone() {
            let (start, direction, diameter, depth) = on_part.ok_or_else(|| {
                EditError::new(
                    "This exact shape is stretched. Give it even proportions to drill it.",
                )
            })?;
            let solid = self.workshop.solid(&file)?;
            let axis = direction.map(|part| part * depth);
            let tool = studio_cad::Solid::cylinder(start, axis, diameter / 2.0)?;
            let drilled = solid.cut(&tool)?;
            need(
                removed_something(solid.volume(), drilled.volume()),
                "The hole doesn't touch the part.",
            )?;
            let shape = Shape {
                mesh: mesh_of(&drilled)?,
                solid: Some(drilled),
                recipe: None,
            };
            return self.replace(position, shape, transform);
        }
        // A part made from dimensions keeps them, with the hole as one more.
        if let (Some(recipe), Some((start, direction, diameter, depth))) = (&object.recipe, on_part)
        {
            let mut recipe = recipe.clone();
            recipe.holes.push(Holes {
                start,
                direction,
                diameter,
                depth,
                count: 1,
                step: [0.0; 3],
            });
            if recipe.check().is_ok() {
                let shape = Shape {
                    mesh: build(&recipe)?,
                    solid: None,
                    recipe: Some(recipe),
                };
                return self.replace(position, shape, transform);
            }
        }
        let tool = rod(start, direction, diameter, depth, 64)?;
        self.take_away(position, tool, "The hole doesn't touch the part.")
    }

    pub fn cut_box(&mut self, object: u32, corner: [f64; 3], size: [f64; 3]) -> Result<()> {
        usable_place(&corner)?;
        size.into_iter().try_for_each(usable_cut)?;
        let position = self.only(object)?;
        let tool = block(corner, size)?;
        self.take_away(position, tool, "The opening doesn't touch the part.")
    }

    fn take_away(&mut self, position: usize, tool: Solid, missed: &str) -> Result<()> {
        let target = self.world(position)?.to_solid()?;
        let before = target.volume()?;
        let result = subtract(&[target, tool])?;
        need(removed_something(before, result.volume()?), missed)?;
        let mesh = Mesh::from_solid(&result)?;
        self.replace(position, mesh.into(), Transform::IDENTITY)
    }

    pub fn add_base(&mut self, object: u32, thick: f64, margin: f64, sink: f64) -> Result<()> {
        usable_length(thick)?;
        need(
            number_within(margin, 0.0, 100.0) && number_within(sink, 0.001, 5.0),
            "Use a margin of 0 to 100 mm, and sink it in by 0.001 to 5 mm.",
        )?;
        let position = self.only(object)?;
        let target = self.world(position)?.to_solid()?;
        let bounds = self.scene.objects[position].bounds;
        let ([left, front, bottom], [right, back, _]) = (bounds.min, bounds.max);
        let corner = [
            left - margin,
            front - margin,
            bottom - thick + sink.min(thick / 2.0),
        ];
        let size = [
            right - left + 2.0 * margin,
            back - front + 2.0 * margin,
            thick,
        ];
        let base = block(corner, size)?;
        need(
            overlap(&target, &base)? > 1e-12,
            "The base doesn't touch the part. Sink it in further.",
        )?;
        let mesh = Mesh::from_solid(&join(&[target, base])?)?;
        self.replace(position, mesh.into(), Transform::IDENTITY)
    }

    /// Adds blocks to an object, or cuts them out of it. Makes a new object if there isn't one.
    pub fn add_blocks(&mut self, rows: &Rows, put: &crate::Blocks, name: &str) -> Result<()> {
        usable_place(&put.at)?;
        usable_length(put.depth)?;
        need(
            number_within(put.size, SHORTEST, 100.0),
            "Blocks must be between 0.02 and 100 mm.",
        )?;
        let tool = blocks(rows, put.size, put.depth, put.at)?;
        let Some(object) = put.onto else {
            need(!put.sink, "Pick an object to cut it into.")?;
            let mesh = Mesh::from_solid(&tool)?;
            let plate = put
                .plate
                .clone()
                .unwrap_or_else(|| self.scene.plates[0].id.clone());
            return self.add_object(name, mesh.into(), Transform::IDENTITY, &plate);
        };
        let position = self.only(object)?;
        let target = self.world(position)?.to_solid()?;
        need(
            overlap(&target, &tool)? > TOUCHING,
            "It doesn't touch the part. Move it, or make it thicker.",
        )?;
        let before = target.volume()?;
        let solids = [target, tool];
        let result = if put.sink {
            subtract(&solids)?
        } else {
            join(&solids)?
        };
        need(
            (result.volume()? - before).abs() > TOUCHING,
            "That wouldn't change the part.",
        )?;
        let mesh = Mesh::from_solid(&result)?;
        self.replace(position, mesh.into(), Transform::IDENTITY)
    }

    fn plain_mesh(&mut self, position: usize) -> Result<Arc<Mesh>> {
        let object = &self.scene.objects[position];
        need(
            object.solid.is_none() && object.recipe.is_none(),
            "This part is exact, so it doesn't need that.",
        )?;
        let file = object.mesh.clone();
        self.workshop.mesh(&file)
    }

    pub fn repair(&mut self, object: u32, options: Repair) -> Result<()> {
        let position = self.only(object)?;
        let mesh = self.plain_mesh(position)?;
        let repaired = mesh.repair(options)?;
        let (removed, added) = (repaired.removed, repaired.added);
        let turned = repaired.kept.iter().filter(|(_, turned)| *turned).count();
        if (removed, added, turned) == (0, 0, 0) {
            self.notes.push("Nothing needed repairing.".to_owned());
            return Ok(());
        }
        self.notes.push(format!(
            "Triangles removed: {removed}. Added: {added}. Turned the right way: {turned}."
        ));
        let transform = self.scene.objects[position].transform;
        self.keep_paint(position, &repaired.kept, &repaired.mesh)?;
        self.store(position, repaired.mesh.into(), transform)
    }

    pub fn simplify(&mut self, object: u32, tolerance: f64) -> Result<()> {
        let position = self.only(object)?;
        let mesh = self.plain_mesh(position)?;
        let simple = mesh.simplify(tolerance)?;
        if simple.triangles().len() >= mesh.triangles().len() {
            let note = "It can't get simpler without moving the surface further.";
            self.notes.push(note.to_owned());
            return Ok(());
        }
        let transform = self.scene.objects[position].transform;
        self.replace(position, simple.into(), transform)
    }
}

fn moved_to([x, y, z]: [f64; 3]) -> Result<Transform> {
    Ok(Transform::new([
        [1.0, 0.0, 0.0, x],
        [0.0, 1.0, 0.0, y],
        [0.0, 0.0, 1.0, z],
    ])?)
}
