//! Filaments, and the paint on triangles.

use crate::{MAX_NUMBER, Object};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use studio_mesh::Colour;

/// A filament the model asks for. The user still picks a real spool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filament {
    pub id: u32,
    pub material: String,
    pub name: Option<String>,
    pub colour: Colour,
}

/// Materials that print at different settings, so they can't stand in for each other.
const FAMILIES: [&str; 10] = [
    "PLA", "PETG", "ABS", "ASA", "TPU", "PA", "PC", "PVA", "HIPS", "PP",
];

impl Filament {
    /// The kind of plastic, such as PLA for "PLA Silk". `None` if the material doesn't say.
    pub fn family(&self) -> Option<&'static str> {
        let material = self.material.to_uppercase();
        let mut words = material.split(|letter: char| !letter.is_ascii_alphanumeric());
        words.find_map(|word| FAMILIES.into_iter().find(|family| *family == word))
    }

    /// What people call it.
    pub fn label(&self) -> &str {
        self.name.as_ref().unwrap_or(&self.material)
    }
}

/// Whether something has to go somewhere, or must stay away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Force {
    Enforce,
    Block,
}

/// How many triangles lost each kind of paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LostPaint {
    pub filaments: usize,
    #[serde(default)]
    pub supports: usize,
    #[serde(default)]
    pub seams: usize,
    pub colours: usize,
    /// Another slicer's painting.
    pub vendor: usize,
}

impl LostPaint {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn counts(&self) -> [usize; 5] {
        [
            self.filaments,
            self.supports,
            self.seams,
            self.colours,
            self.vendor,
        ]
    }

    pub fn total(&self) -> usize {
        self.counts().into_iter().sum()
    }

    /// Whether these can be real. Counts from elsewhere could be too large to add up.
    pub(crate) fn is_plausible(&self) -> bool {
        self.counts()
            .into_iter()
            .all(|count| count <= MAX_NUMBER as usize)
    }

    #[must_use]
    pub fn and(self, more: Self) -> Self {
        Self {
            filaments: self.filaments + more.filaments,
            supports: self.supports + more.supports,
            seams: self.seams + more.seams,
            colours: self.colours + more.colours,
            vendor: self.vendor + more.vendor,
        }
    }
}

impl<F> Object<F> {
    /// How many triangles each layer of paint covers.
    pub fn paint(&self) -> LostPaint {
        LostPaint {
            filaments: self.face_filaments.len(),
            supports: self.support_paint.len(),
            seams: self.seam_paint.len(),
            colours: self.corner_colours.len(),
            vendor: self.vendor_paint.len(),
        }
    }

    /// How many triangles have paint, counting each layer.
    pub fn painted(&self) -> usize {
        self.paint().total()
    }

    pub(crate) fn last_painted(&self) -> Option<u32> {
        fn last<T>(layer: &BTreeMap<u32, T>) -> Option<u32> {
            layer.last_key_value().map(|(face, _)| *face)
        }
        let layers = [
            last(&self.face_filaments),
            last(&self.support_paint),
            last(&self.seam_paint),
            last(&self.corner_colours),
            last(&self.vendor_paint),
        ];
        layers.into_iter().flatten().max()
    }

    /// Takes off every layer of paint, and says how much there was.
    pub fn take_paint(&mut self) -> LostPaint {
        let lost = self.paint();
        self.face_filaments.clear();
        self.support_paint.clear();
        self.seam_paint.clear();
        self.corner_colours.clear();
        self.vendor_paint.clear();
        lost
    }

    /// Moves the paint along after triangles got other numbers. For each triangle there is now,
    /// `kept` says which one it was, and whether it was turned around since.
    pub fn keep_paint(&mut self, kept: &[(u32, bool)]) {
        fn moved<T: Clone>(layer: &mut BTreeMap<u32, T>, kept: &[(u32, bool)]) {
            if layer.is_empty() {
                return;
            }
            let kept = kept.iter().enumerate();
            let paint =
                kept.filter_map(|(now, (was, _))| Some((now as u32, layer.get(was)?.clone())));
            *layer = paint.collect();
        }
        moved(&mut self.face_filaments, kept);
        moved(&mut self.support_paint, kept);
        moved(&mut self.seam_paint, kept);
        moved(&mut self.vendor_paint, kept);
        moved(&mut self.corner_colours, kept);
        for (face, colours) in &mut self.corner_colours {
            if kept[*face as usize].1 {
                colours.reverse();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_of_plastic_is_read_from_the_name() {
        let family = |material: &str| {
            let filament = Filament {
                id: 1,
                material: material.to_owned(),
                name: None,
                colour: [0; 4],
            };
            filament.family()
        };
        assert_eq!(family("PLA"), Some("PLA"));
        assert_eq!(family("generic petg-hf"), Some("PETG"));
        assert_eq!(family("PA6-CF"), None);
        assert_eq!(family("Bambu PA-CF"), Some("PA"));
        assert_eq!(family("Wood"), None);
    }
}
