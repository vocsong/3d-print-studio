//! The shapes and pictures that are in memory, by their numbers in the library.

use crate::view::Skin;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};
use studio_core::{AssetId, Error, Store};
use studio_edit::Saved;
use studio_mesh::{Image, Mesh, Unit};
use studio_scene::{FileKind, Scene, Texture};

/// What isn't in use any more is kept for undo, until there's this much in memory.
const KEPT_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub struct Shapes {
    pub meshes: HashMap<i64, Arc<Mesh>>,
    /// `None` for a picture that can't be read. It's only for show, so that isn't a problem.
    images: HashMap<i64, Option<Arc<Image>>>,
    places: HashMap<i64, Arc<Vec<u8>>>,
}

/// Files that a scene needs, and what for.
pub type Wanted = BTreeSet<(i64, FileKind)>;

fn used(scene: &Scene<i64>) -> Wanted {
    let mut used = BTreeSet::new();
    for object in &scene.objects {
        used.insert((object.mesh, FileKind::Mesh));
        if let Some(texture) = &object.texture {
            used.insert((texture.image, FileKind::Picture));
            used.insert((texture.corners, FileKind::PicturePlaces));
        }
    }
    used
}

impl Shapes {
    fn has(&self, (file, kind): &(i64, FileKind)) -> bool {
        match kind {
            FileKind::Mesh => self.meshes.contains_key(file),
            FileKind::Picture => self.images.contains_key(file),
            FileKind::PicturePlaces => self.places.contains_key(file),
            FileKind::Solid | FileKind::Original => true,
        }
    }

    /// What still has to be read for this scene.
    pub fn missing(&self, scene: &Scene<i64>) -> Wanted {
        let used = used(scene);
        used.into_iter().filter(|file| !self.has(file)).collect()
    }

    /// Reads files. Calls `check` before each.
    pub fn read(
        store: &Store,
        wanted: &Wanted,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let mut shapes = Self::default();
        for (file, kind) in wanted {
            check()?;
            let bytes = store.read_asset(AssetId(*file));
            match kind {
                FileKind::Mesh => {
                    let mesh = Mesh::from_stl(&bytes?, Unit::Millimetre);
                    let mesh = mesh.map_err(|error| Error::Job(error.to_string()))?;
                    shapes.meshes.insert(*file, Arc::new(mesh));
                }
                FileKind::Picture => {
                    let image = bytes.ok().and_then(|bytes| Image::from_png(&bytes));
                    shapes.images.insert(*file, image.map(Arc::new));
                }
                FileKind::PicturePlaces => {
                    let places = Arc::new(bytes.unwrap_or_default());
                    shapes.places.insert(*file, places);
                }
                FileKind::Solid | FileKind::Original => {}
            }
        }
        Ok(shapes)
    }

    pub fn add(&mut self, more: Self) {
        self.meshes.extend(more.meshes);
        self.images.extend(more.images);
        self.places.extend(more.places);
    }

    pub fn add_saved(&mut self, saved: &Saved) {
        let meshes = saved.meshes.iter();
        self.meshes
            .extend(meshes.map(|(file, mesh)| (*file, mesh.clone())));
        let places = saved.places.iter();
        self.places
            .extend(places.map(|(file, places)| (*file, places.clone())));
    }

    fn bytes(&self) -> usize {
        // A corner of a mesh is three numbers, and so is a triangle.
        let mesh = |mesh: &Arc<Mesh>| 12 * (mesh.vertices().len() + mesh.triangles().len());
        let meshes: usize = self.meshes.values().map(mesh).sum();
        let images = self.images.values().flatten();
        let places = self.places.values();
        meshes
            + images.map(|image| image.rgb.len()).sum::<usize>()
            + places.map(|places| places.len()).sum::<usize>()
    }

    /// Lets go of what this scene doesn't use, once there's a lot in memory.
    pub fn tidy(&mut self, scene: &Scene<i64>) {
        if self.bytes() > KEPT_BYTES {
            let used = used(scene);
            self.meshes
                .retain(|file, _| used.contains(&(*file, FileKind::Mesh)));
            self.images
                .retain(|file, _| used.contains(&(*file, FileKind::Picture)));
            self.places
                .retain(|file, _| used.contains(&(*file, FileKind::PicturePlaces)));
        }
    }

    pub fn places(&self, file: i64) -> Option<Arc<Vec<u8>>> {
        self.places.get(&file).cloned()
    }

    /// The picture on a mesh with this many triangles, or `None` if it can't be shown.
    pub fn skin<F>(
        &self,
        texture: &Texture<F>,
        image: i64,
        places: Option<Arc<Vec<u8>>>,
        triangles: usize,
    ) -> Option<Skin> {
        const PLACE_BYTES: usize = 24;
        let places = places.filter(|places| places.len() == triangles * PLACE_BYTES)?;
        Some(Skin {
            image: self.images.get(&image)?.clone()?,
            places,
            sampler: texture.sampler,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_that_are_not_used_do_not_pile_up() {
        let scene = Scene {
            format: 1,
            objects: Vec::new(),
            plates: Vec::new(),
            filaments: Vec::new(),
            imports: Vec::new(),
        };
        let mut shapes = Shapes::default();
        let image = |side: u32| Image {
            width: side,
            height: side,
            rgb: vec![0; (side * side * 3) as usize],
        };
        let mut most = 0;
        for number in 0..40 {
            shapes.images.insert(number, Some(Arc::new(image(2048))));
            shapes.places.insert(number, Arc::new(vec![0; 1000]));
            shapes.tidy(&scene);
            most = most.max(shapes.images.len());
            assert!(shapes.bytes() <= KEPT_BYTES);
        }
        // Undo still finds the last few.
        assert!(most >= 8, "{most}");
        // Small ones never add up to much.
        let mut shapes = Shapes::default();
        for number in 0..40 {
            shapes.images.insert(number, Some(Arc::new(image(64))));
            shapes.tidy(&scene);
        }
        assert_eq!(shapes.images.len(), 40);
    }
}
