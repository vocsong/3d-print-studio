//! What Studio adds to the 3MF files it writes.

use crate::Scene;
use serde::{Deserialize, Serialize};
use studio_mesh::{Transform, clean_name};

/// Everything about a project that a 3MF file has no place for, such as plates and paint for
/// supports. Opening the file again gives back the same project. Other programs ignore this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileNotes {
    /// The SHA-256 of the model in the same file. If another program changed that, these notes
    /// are out of date.
    pub model: String,
    /// The shapes are in the model, so here each is a number: how many come before it there.
    pub scene: Scene<usize>,
}

/// From one plate to the next. Other programs would show all plates on top of each other, so
/// they're laid out next to each other, the way Bambu Studio does it.
const PLATE_STEP: f64 = 256.0 * 1.2;
/// No text in a project is longer than this.
const MAX_TEXT: usize = 16 * 1024;
/// Studio counts up from 1, so its own files stay far below this. With a higher number there could be
/// no room left for new parts.
const HIGHEST: u32 = 1_000_000;

/// How far a plate is from the first one in a 3MF file with this many plates. `plate` counts from
/// zero.
pub fn plate_place(plate: usize, plates: usize) -> [f64; 2] {
    let columns = (1..).find(|columns| columns * columns >= plates);
    let columns = columns.unwrap_or(1);
    let (column, row) = (plate % columns, plate / columns);
    [column as f64 * PLATE_STEP, row as f64 * -PLATE_STEP]
}

/// Where everything on that plate goes. It doesn't turn or change anything.
pub fn moved_to_plate([x, y]: [f64; 2]) -> [[f64; 4]; 3] {
    [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, 0.0]]
}

impl FileNotes {
    /// Makes sure that the names are like all others: short, and without anything that doesn't
    /// show. Studio only writes such names, but a file can come from anyone. Returns false if
    /// there's something in it that Studio would never write.
    pub fn tidy(&mut self) -> bool {
        let clean = |name: &mut String, otherwise: &str| {
            *name = clean_name(Some(&*name), otherwise);
        };
        for object in &mut self.scene.objects {
            clean(&mut object.name, "Part");
            if let Some(role) = &mut object.vendor_role {
                clean(role, "part");
            }
        }
        for plate in &mut self.scene.plates {
            if let Some(name) = &mut plate.name {
                clean(name, "Plate");
            }
        }
        for filament in &mut self.scene.filaments {
            clean(&mut filament.material, "Filament");
            if let Some(name) = &mut filament.name {
                clean(name, "Filament");
            }
        }
        let plain = |id: &str| clean_name(Some(id), "") == id && !id.is_empty();
        let paint = self
            .scene
            .objects
            .iter()
            .flat_map(|object| object.vendor_paint.values());
        let mut texts = paint.flatten().flat_map(|(key, value)| [key, value]);
        self.scene.plates.iter().all(|plate| plain(&plate.id))
            && texts.all(|text| text.len() <= MAX_TEXT)
            && self.scene.numbers().all(|number| number <= HIGHEST)
    }

    /// Whether each object is where the model in the file has it, and prints if it does there.
    /// `model` says that for each shape.
    pub fn fits_places(&self, model: &[(Transform, bool)]) -> bool {
        let plates = &self.scene.plates;
        self.scene.objects.iter().all(|object| {
            let plate = plates
                .iter()
                .position(|plate| plate.objects.contains(&object.id));
            let away = plate.map(|plate| plate_place(plate, plates.len()));
            let away = away.and_then(|away| Transform::new(moved_to_plate(away)).ok());
            let place = away.and_then(|away| away.after(&object.transform).ok());
            let there = model.get(object.mesh);
            place.zip(there).is_some_and(|(place, (there, prints))| {
                let numbers = place.rows().as_flattened().iter();
                // The same arithmetic on the same numbers, so only rounding can differ.
                let same = numbers
                    .zip(there.rows().as_flattened())
                    .all(|(a, b)| (a - b).abs() <= 1e-9 * a.abs().max(1.0));
                same && *prints == object.printable
            })
        })
    }
}
