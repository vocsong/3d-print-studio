//! Exact numbers about a part that has an exact shape. The helper finds them, because a damaged
//! shape could crash the CAD library.

use crate::side::{Form, Side};
use glam::DVec3;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, path::Path};
use studio_cad::{SideForm, Solid};
use studio_core::{AssetId, Error, Store};
use studio_edit::{build_exact, input_name};
use studio_mesh::{Bounds, MAX_COORDINATE, Transform};
use studio_scene::{Object, Recipe};
use studio_worker::{Failure, Output, Worker, nonsense};

/// The kind of task this is.
pub const MEASURE: &str = "measure";

type Point = [f64; 3];

/// Where the exact shape comes from.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    /// A library file.
    File(i64),
    Recipe(Recipe),
}

#[derive(Serialize, Deserialize)]
struct Request {
    source: Source,
    place: Transform,
    /// The triangle that was clicked, where it is on the plate.
    triangle: [Point; 3],
}

/// What's known exactly about a part, where it is on the plate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exact {
    pub bounds: Bounds,
    /// The side that was clicked.
    pub side: Option<Side>,
}

/// Whether [`exact`] can say anything about this part.
pub fn is_exact<F>(object: &Object<F>) -> bool {
    object.solid.is_some() || object.recipe.is_some()
}

/// Measures a part, and the side that a triangle of its mesh is on.
pub fn exact(
    store: &Store,
    worker: &Worker,
    object: &Object<i64>,
    triangle: [Point; 3],
    check: impl Fn() -> Result<(), Error>,
) -> Result<Exact, Error> {
    let (source, inputs) = match (object.solid, &object.recipe) {
        (Some(file), _) => {
            let bytes = store.read_asset(AssetId(file))?;
            (Source::File(file), vec![(input_name(file), bytes)])
        }
        (None, Some(recipe)) => (Source::Recipe(recipe.clone()), Vec::new()),
        (None, None) => {
            let text = "This part has no exact shape.";
            return Err(Error::Job(text.to_owned()));
        }
    };
    let request = Request {
        source,
        place: object.transform,
        triangle,
    };
    let inputs: Vec<_> = inputs.iter().map(|(n, b)| (n.as_str(), &b[..])).collect();
    let folder = store.work_folder()?;
    let (exact, _): (Exact, _) = worker.run(MEASURE, &request, &inputs, folder.path(), &check)?;
    if exact.makes_sense() {
        Ok(exact)
    } else {
        Err(nonsense())
    }
}

/// The helper's side.
pub fn measure(request: Value, folder: &Path, _: &mut Output) -> Result<Value, Failure> {
    let Request {
        source,
        place,
        triangle,
    } = serde_json::from_value(request)?;
    let solids = match source {
        Source::File(file) => {
            let bytes = fs::read(folder.join(input_name(file)))?;
            Solid::from_brep(&bytes).map_err(Failure::refused)?
        }
        Source::Recipe(recipe) => build_exact(&recipe).map_err(Failure::refused)?,
    };
    // The corners of a mirrored triangle go around the other way.
    let [a, b, c] = triangle;
    let triangle = if place.mirrors() { [a, c, b] } else { triangle };
    let mut whole: Option<Bounds> = None;
    let mut side = None;
    for solid in &solids {
        let placed = solid
            .placed(place.rows())
            .map_err(|_| Failure::refused("It's stretched, so nothing exact is known about it."))?;
        let studio_cad::Bounds { min, max } = placed.bounds().map_err(Failure::refused)?;
        let bounds = Bounds { min, max };
        whole = Some(whole.map_or(bounds, |whole| whole.with(&bounds)));
        side = side.or_else(|| placed.side_of(triangle).map(told));
    }
    let bounds = whole.ok_or_else(|| Failure::refused("The exact shape is empty."))?;
    Ok(serde_json::to_value(Exact { bounds, side })?)
}

fn told(side: studio_cad::Side) -> Side {
    let form = match side.form {
        SideForm::Flat { facing } => Form::Flat {
            facing,
            middle: side.middle,
            openings: Some(side.openings),
        },
        SideForm::Round {
            axis,
            on,
            radius,
            length,
            whole,
            hollow,
        } => {
            let (along, on) = (DVec3::from(axis), DVec3::from(on));
            let away = (DVec3::from(side.middle) - on).dot(along);
            Form::Round {
                axis,
                middle: (on + along * away).to_array(),
                radius,
                length,
                whole,
                hollow,
            }
        }
        SideForm::Other => Form::Other,
    };
    Side {
        area: side.area,
        form,
    }
}

impl Exact {
    fn makes_sense(&self) -> bool {
        let place = |point: &Point| {
            point
                .iter()
                .all(|part| part.is_finite() && part.abs() <= 2.0 * MAX_COORDINATE)
        };
        let direction = |way: &Point| (DVec3::from(*way).length() - 1.0).abs() < 1e-6;
        let size = |number: f64| number.is_finite() && number > 0.0;
        let Bounds { min, max } = &self.bounds;
        let side = self.side.is_none_or(|side| {
            size(side.area)
                && match side.form {
                    Form::Flat { facing, middle, .. } => direction(&facing) && place(&middle),
                    Form::Round {
                        axis,
                        middle,
                        radius,
                        length,
                        ..
                    } => direction(&axis) && place(&middle) && size(radius) && size(length),
                    Form::Other => true,
                }
        });
        place(min) && place(max) && (0..3).all(|axis| min[axis] < max[axis]) && side
    }
}
