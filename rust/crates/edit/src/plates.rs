//! Copying, deleting and naming objects, and the plates they're on.

use crate::{EditError, Editor, Result, need, usable_place};
use std::collections::BTreeMap;
use studio_mesh::{MAX_OBJECTS, clean_name};
use studio_scene::Plate;

/// A name without anything that doesn't show.
fn name_from(text: &str) -> Result<String> {
    match clean_name(Some(text), "") {
        name if name.is_empty() => Err(EditError::new("Give it a name.")),
        name => Ok(name),
    }
}

impl<F: Clone> Editor<'_, F> {
    pub(crate) fn new_id(&self) -> u32 {
        let ids = self.scene.objects.iter().map(|object| object.id);
        ids.max().unwrap_or(0) + 1
    }

    pub fn duplicate(&mut self, objects: &[u32], by: [f64; 3], plate: Option<&str>) -> Result<()> {
        usable_place(&by)?;
        let onto = plate.map(|plate| self.find_plate(plate)).transpose()?;
        let mut groups = BTreeMap::new();
        for position in self.find(objects)? {
            need(
                self.scene.objects.len() < MAX_OBJECTS,
                "A project can have up to 128 objects.",
            )?;
            let mut copy = self.scene.objects[position].clone();
            let plate = onto.unwrap_or_else(|| self.plate_of(copy.id));
            copy.id = self.new_id();
            // Copies of a group's parts make a group of their own.
            copy.group = copy
                .group
                .map(|old| *groups.entry(old).or_insert_with(|| self.new_group()));
            copy.name = clean_name(Some(&format!("{} copy", copy.name)), "Copy");
            // It isn't a part of the imported file's tree.
            copy.source = None;
            self.scene.plates[plate].objects.push(copy.id);
            self.scene.objects.push(copy);
            let last = self.scene.objects.len() - 1;
            self.move_by(&[self.scene.objects[last].id], by)?;
        }
        Ok(())
    }

    fn new_group(&self) -> u32 {
        let groups = self.scene.objects.iter().filter_map(|object| object.group);
        groups.max().unwrap_or(0) + 1
    }

    pub fn group(&mut self, objects: &[u32]) -> Result<()> {
        need(objects.len() > 1, "Pick at least two objects to group.")?;
        let group = self.new_group();
        for position in self.find(objects)? {
            self.scene.objects[position].group = Some(group);
        }
        Ok(())
    }

    pub fn ungroup(&mut self, objects: &[u32]) -> Result<()> {
        let mut apart = Vec::new();
        for position in self.find(objects)? {
            apart.extend(self.scene.objects[position].group);
        }
        need(!apart.is_empty(), "These objects aren't in a group.")?;
        for object in &mut self.scene.objects {
            object.group = object.group.filter(|group| !apart.contains(group));
        }
        Ok(())
    }

    pub fn delete(&mut self, objects: &[u32]) -> Result<()> {
        self.find(objects)?;
        self.scene
            .objects
            .retain(|object| !objects.contains(&object.id));
        for plate in &mut self.scene.plates {
            plate.objects.retain(|id| !objects.contains(id));
        }
        Ok(())
    }

    pub fn rename(&mut self, object: u32, name: &str) -> Result<()> {
        let position = self.find(&[object])?[0];
        self.scene.objects[position].name = name_from(name)?;
        Ok(())
    }

    pub fn move_to_plate(&mut self, objects: &[u32], plate: &str) -> Result<()> {
        self.find(objects)?;
        let onto = self.find_plate(plate)?;
        for plate in &mut self.scene.plates {
            plate.objects.retain(|id| !objects.contains(id));
        }
        self.scene.plates[onto].objects.extend(objects);
        Ok(())
    }

    pub fn add_plate(&mut self) -> Result<()> {
        let plates = &mut self.scene.plates;
        need(
            plates.len() < MAX_OBJECTS,
            "A project can have up to 128 plates.",
        )?;
        let id = (1..)
            .map(|number: usize| number.to_string())
            .find(|id| plates.iter().all(|plate| plate.id != *id))
            .expect("there are more numbers than plates");
        plates.push(Plate {
            id,
            name: None,
            objects: Vec::new(),
        });
        Ok(())
    }

    pub fn rename_plate(&mut self, plate: &str, name: &str) -> Result<()> {
        let position = self.find_plate(plate)?;
        self.scene.plates[position].name = Some(name_from(name)?);
        Ok(())
    }

    pub fn remove_plate(&mut self, plate: &str) -> Result<()> {
        let position = self.find_plate(plate)?;
        let plates = &mut self.scene.plates;
        need(
            plates[position].objects.is_empty(),
            "Move or delete what's on the plate first.",
        )?;
        need(plates.len() > 1, "A project needs at least one plate.")?;
        plates.remove(position);
        Ok(())
    }
}
