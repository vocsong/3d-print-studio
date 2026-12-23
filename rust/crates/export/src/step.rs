//! STEP files, for other CAD programs. Only exact shapes can go in them.

use studio_cad::{CadError, Solid};
use studio_edit::build_exact;
use studio_scene::Object;
use studio_worker::Failure;

/// Finds the exact shape in a file.
pub type FindSolid<'a, F> = &'a mut dyn FnMut(&F) -> Result<Solid, Failure>;

/// Writes these parts where they are on the plate.
pub fn write<F>(objects: &[&Object<F>], solid: FindSolid<'_, F>) -> Result<Vec<u8>, Failure> {
    let inexact = |object: &&&Object<F>| object.solid.is_none() && object.recipe.is_none();
    if let Some(object) = objects.iter().find(inexact) {
        return Err(Failure::refused(format!(
            "STEP files need exact shapes, and {} is made of triangles. Use 3MF or STL for it.",
            object.name
        )));
    }
    let mut solids = Vec::new();
    for object in objects {
        let whole = match (&object.solid, &object.recipe) {
            (Some(file), _) => vec![solid(file)?],
            (None, Some(recipe)) => build_exact(recipe).map_err(Failure::refused)?,
            (None, None) => Vec::new(),
        };
        for part in whole {
            let placed = part.placed(object.transform.rows()).map_err(|_| {
                Failure::refused(format!(
                    "{} is stretched. Give it even proportions to export it as STEP.",
                    object.name
                ))
            });
            solids.push(placed?);
        }
    }
    let file = Solid::all_to_step(&solids).map_err(Failure::refused)?;
    check(&file, &solids)?;
    Ok(file)
}

/// Reads the file back, to be sure that it's complete.
fn check(file: &[u8], solids: &[Solid]) -> Result<(), Failure> {
    let wrong = || Failure::refused("The file didn't come out right, so it wasn't saved.");
    let back = match Solid::from_step(file) {
        Ok(back) => back,
        Err(CadError::TooLarge) => return Err(Failure::refused(CadError::TooLarge)),
        Err(_) => return Err(wrong()),
    };
    let volumes = |solids: &[Solid]| {
        let mut volumes: Vec<_> = solids.iter().map(Solid::volume).collect();
        volumes.sort_by(f64::total_cmp);
        volumes
    };
    let (there, here) = (volumes(&back), volumes(solids));
    // The library adds up round surfaces in steps, and not always the same ones.
    let same = |(there, here): (&f64, &f64)| (there / here - 1.0).abs() < 1e-5;
    if there.len() == here.len() && there.iter().zip(&here).all(same) {
        Ok(())
    } else {
        Err(wrong())
    }
}
