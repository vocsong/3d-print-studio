//! What each project looks like. It's drawn once in the background, and then kept in the library.

use crate::{
    engine::{Engine, Working},
    project::items_of,
    shapes::Shapes,
    view::{Still, draw_still},
};
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::{ImageFormat, RgbaImage};
use std::{collections::HashMap, io::Cursor};
use studio_core::{Error, Project, ProjectId, ProjectPicture, Store};
use studio_scene::Scene;

/// In pixels. Twice as large as it's shown, for screens with small ones.
const SIZE: [usize; 2] = [480, 240];
/// How many are read or drawn at the same time.
const AT_ONCE: usize = 4;

#[derive(Default)]
pub struct Pictures {
    shown: HashMap<ProjectId, Shown>,
    coming: Vec<Coming>,
}

struct Shown {
    revision: i64,
    /// `None` if there's nothing to see, or if it can't be drawn.
    picture: Option<TextureHandle>,
}

struct Coming {
    id: ProjectId,
    revision: i64,
    work: Working<Option<Still>>,
}

impl Pictures {
    /// Takes over what's ready.
    pub fn receive(&mut self, context: &Context) {
        self.coming.retain(|coming| {
            let Some(answer) = coming.work.answer() else {
                return true;
            };
            let picture = answer.ok().flatten().map(|still| {
                let image = ColorImage::from_rgba_unmultiplied(still.size, &still.bytes);
                let name = format!("project {}", coming.id.0);
                context.load_texture(name, image, TextureOptions::LINEAR)
            });
            let revision = coming.revision;
            self.shown.insert(coming.id, Shown { revision, picture });
            false
        });
    }

    /// What a project looks like. If that isn't known yet, it will be in a moment. Until then it's
    /// what it looked like before.
    pub fn get(&mut self, engine: &Engine, project: &Project) -> Option<&TextureHandle> {
        let (id, revision) = (project.id, project.current_revision);
        let known = self.shown.get(&id).map(|shown| shown.revision);
        let waits = self.coming.iter().any(|coming| coming.id == id);
        if known != Some(revision) && !waits && self.coming.len() < AT_ONCE {
            let work = engine.work(false, move |store, check| find(store, id, revision, check));
            self.coming.push(Coming { id, revision, work });
        }
        self.shown.get(&id)?.picture.as_ref()
    }
}

/// Reads the picture of this version from the library, or draws it and puts it there.
fn find(
    store: &Store,
    id: ProjectId,
    revision: i64,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<Option<Still>, Error> {
    if let Some(known) = store.picture(id)?
        && known.revision == revision
    {
        return Ok(known.file.and_then(|file| decode(&file)));
    }
    let scene: Scene<i64> = serde_json::from_value(store.revision(id, revision)?.scene)?;
    let still = draw(store, &scene, check)?;
    let file = still.as_ref().and_then(encode);
    // It may be gone by now, and it can be drawn again.
    let _ = store.save(|changes| changes.save_picture(id, &ProjectPicture { revision, file }));
    Ok(still)
}

/// Draws the first plate that has anything on it.
fn draw(
    store: &Store,
    scene: &Scene<i64>,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<Option<Still>, Error> {
    let mut plates = scene.plates.iter();
    let Some(plate) = plates.find(|plate| !plate.objects.is_empty()) else {
        return Ok(None);
    };
    let mut only = scene.clone();
    only.objects
        .retain(|object| plate.objects.contains(&object.id));
    let shapes = Shapes::read(store, &Shapes::default().missing(&only), check)?;
    check()?;
    Ok(draw_still(&items_of(scene, &plate.id, &shapes), SIZE))
}

fn encode(still: &Still) -> Option<Vec<u8>> {
    let [width, height] = still.size.map(|side| side as u32);
    let image = RgbaImage::from_raw(width, height, still.bytes.clone())?;
    let mut file = Cursor::new(Vec::new());
    image.write_to(&mut file, ImageFormat::Png).ok()?;
    Some(file.into_inner())
}

fn decode(file: &[u8]) -> Option<Still> {
    let image = image::load_from_memory_with_format(file, ImageFormat::Png).ok()?;
    let image = image.into_rgba8();
    Some(Still {
        size: [image.width() as usize, image.height() as usize],
        bytes: image.into_raw(),
    })
}
