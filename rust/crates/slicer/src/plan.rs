//! Whether a plate can be sliced, and what the print would leave out.

use crate::{
    archive::fits,
    engine::{Profile, ROOM},
    input::MAX_TRIANGLES,
};
use std::collections::BTreeSet;
use studio_mesh::{Role, Status};
use studio_scene::{Object, Plate, Scene};

const ELSEWHERE: &str = "Export a 3MF and slice it in Bambu Studio.";
/// Names in messages. Longer ones are cut.
const NAME: usize = 40;

/// What would be printed: everything on the plate that isn't switched off.
pub fn parts<'a, F>(scene: &'a Scene<F>, plate: &Plate) -> Vec<&'a Object<F>> {
    let objects = plate.objects.iter();
    let objects = objects.filter_map(|id| scene.objects.iter().find(|object| object.id == *id));
    objects
        .filter(|object| object.printable || object.vendor_role.is_some())
        .collect()
}

/// The kind of plastic for this plate, if it only uses one and that's a known kind.
pub fn material<F>(scene: &Scene<F>, plate: &Plate) -> Option<&'static str> {
    let used = filaments(&parts(scene, plate));
    let mut used = used.iter();
    let one = used.next().filter(|_| used.next().is_none())?;
    let found = scene.filaments.iter().find(|filament| filament.id == *one);
    found?.family()
}

fn filaments<F>(parts: &[&Object<F>]) -> BTreeSet<u32> {
    parts.iter().filter_map(|part| part.filament).collect()
}

/// Everything that has to be changed before this plate can be sliced with these settings.
pub fn obstacles<F>(scene: &Scene<F>, plate: &Plate, profile: &Profile) -> Vec<String> {
    let parts = parts(scene, plate);
    if parts.is_empty() {
        return vec!["There's nothing to print on this plate.".to_owned()];
    }
    let mut found = Vec::new();
    for part in &parts {
        let mut name: String = part.name.chars().take(NAME).collect();
        if name.len() < part.name.len() {
            name.push('…');
        }
        if part.vendor_role.is_some() || part.role != Role::Model {
            found.push(format!(
                "{name} isn't an ordinary part, and Studio can't slice those. Remove it, or \
                 {}",
                lower(ELSEWHERE)
            ));
            continue;
        }
        if part.painted() > 0 || !part.vendor_paint.is_empty() {
            found.push(format!(
                "{name} is painted. Studio can't slice that yet. {ELSEWHERE}"
            ));
        }
        if !part.lost_paint.is_empty() {
            found.push(format!(
                "Paint on {name} was lost when its shape changed. Look at it and say that's fine."
            ));
        }
        if part.report.volume.is_none() {
            found.push(format!("{name} isn't closed. Repair it first."));
        }
        if part.bounds.size()[2] > ROOM[2] {
            found.push(format!("{name} is higher than the printer can print."));
        } else if !fits(&part.bounds) {
            found.push(format!("{name} isn't completely over the bed. Move it."));
        }
    }
    let used = filaments(&parts);
    if used.len() > 1 || used.len() == 1 && parts.iter().any(|part| part.filament.is_none()) {
        found.push(format!(
            "This plate uses several filaments. Studio can only slice one at a time so far. Give \
             all parts the same one, or {}",
            lower(ELSEWHERE)
        ));
    } else if let Some(filament) = scene.filaments.iter().find(|f| used.contains(&f.id))
        && filament.family() != Some(&profile.material)
    {
        found.push(format!(
            "The parts are {}, but these settings are for {}.",
            filament.material, profile.material
        ));
    }
    let triangles: usize = parts.iter().map(|part| part.report.triangles).sum();
    if triangles > MAX_TRIANGLES {
        found.push("The parts are too detailed together. Simplify them first.".to_owned());
    }
    found
}

fn lower(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(char::to_lowercase);
    first.into_iter().flatten().chain(letters).collect()
}

/// What somebody could miss in the print. They have to agree with that first.
pub fn left_out<F>(scene: &Scene<F>, plate: &Plate, profile: &Profile) -> Vec<String> {
    let parts = parts(scene, plate);
    let mut found = Vec::new();
    // Filaments win from colours in the view, so only parts without one still show those.
    let coloured = |part: &&Object<F>| {
        let colours = part.colour.is_some() || !part.corner_colours.is_empty();
        part.filament.is_none() && (colours || part.texture.is_some())
    };
    if parts.iter().any(coloured) {
        found.push("Colours and pictures from the file aren't printed.".to_owned());
    }
    let used = filaments(&parts);
    let filament = scene.filaments.iter().find(|f| used.contains(&f.id));
    if let Some(filament) = filament
        && !filament.material.eq_ignore_ascii_case(&profile.material)
        && filament.family() == Some(&profile.material)
    {
        found.push(format!(
            "{} is sliced with the settings for {}.",
            filament.material, profile.presets.filament
        ));
    }
    let from: BTreeSet<_> = parts.iter().filter_map(|part| part.import).collect();
    let files: Vec<_> = from
        .into_iter()
        .filter_map(|file| scene.imports.get(file))
        .collect();
    if files.iter().any(|file| !file.settings.is_empty()) {
        found.push("The print settings in the file aren't used.".to_owned());
    }
    let partly = files.iter().any(|file| {
        let unread = |finding: &studio_scene::Finding| finding.status == Status::Unsupported;
        !file.unread_parts.is_empty() || file.findings.iter().any(unread)
    });
    if partly {
        found
            .push("Some of what was in the file isn't used. It's listed with the file.".to_owned());
    }
    found
}
