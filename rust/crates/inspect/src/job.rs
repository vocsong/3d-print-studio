//! Checks run in the helper, because cutting damaged shapes could crash the library that does it.

use crate::{Report, Settings, inspect};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, convert::Infallible, fs, path::Path, sync::Arc};
use studio_core::{AssetId, Error, Store};
use studio_edit::input_name;
use studio_mesh::{Mesh, Role, Transform, Unit};
use studio_scene::{Object, Plate, Scene};
use studio_worker::{Failure, Output, Worker, nonsense};

/// The kind of task this is.
pub const INSPECT: &str = "inspect";

/// A part to look at. `mesh` is a library file.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Part {
    mesh: i64,
    place: Transform,
}

#[derive(Serialize, Deserialize)]
struct Request {
    parts: Vec<Part>,
    settings: Settings,
}

/// What prints on a plate, in order. Another slicer's cut-outs and the like don't.
pub fn printing<'a, F>(scene: &'a Scene<F>, plate: &Plate) -> Vec<&'a Object<F>> {
    let objects = plate.objects.iter();
    let objects = objects.filter_map(|id| scene.objects.iter().find(|object| object.id == *id));
    objects
        .filter(|object| object.printable && object.role == Role::Model)
        .collect()
}

/// Looks at everything that prints on a plate. The report has them in the order of [`printing`].
pub fn inspect_plate(
    store: &Store,
    worker: &Worker,
    scene: &Scene<i64>,
    plate: &Plate,
    settings: Settings,
    check: impl Fn() -> Result<(), Error>,
) -> Result<Report, Error> {
    let objects = printing(scene, plate);
    let parts = objects.iter().map(|object| Part {
        mesh: object.mesh,
        place: object.transform,
    });
    let request = Request {
        parts: parts.collect(),
        settings,
    };
    let mut inputs: Vec<(String, Vec<u8>)> = Vec::new();
    for part in &request.parts {
        check()?;
        let name = input_name(part.mesh);
        if inputs.iter().all(|(known, _)| *known != name) {
            inputs.push((name, store.read_asset(AssetId(part.mesh))?));
        }
    }
    let inputs: Vec<_> = inputs.iter().map(|(n, b)| (n.as_str(), &b[..])).collect();
    let folder = store.work_folder()?;
    let (report, _): (Report, _) = worker.run(INSPECT, &request, &inputs, folder.path(), &check)?;
    let triangles: Vec<_> = objects
        .iter()
        .map(|object| object.report.triangles)
        .collect();
    if report.fits(&triangles) {
        Ok(report)
    } else {
        Err(nonsense())
    }
}

/// The helper's side.
pub fn work(request: Value, folder: &Path, _: &mut Output) -> Result<Value, Failure> {
    let Request { parts, settings } = serde_json::from_value(request)?;
    let mut meshes: HashMap<i64, Arc<Mesh>> = HashMap::new();
    let mut placed = Vec::new();
    for part in parts {
        let mesh = match meshes.get(&part.mesh) {
            Some(mesh) => mesh.clone(),
            None => {
                let bytes = fs::read(folder.join(input_name(part.mesh)))?;
                let mesh = Mesh::from_stl(&bytes, Unit::Millimetre).map_err(Failure::refused)?;
                let mesh = Arc::new(mesh);
                meshes.insert(part.mesh, mesh.clone());
                mesh
            }
        };
        placed.push((mesh, part.place));
    }
    let parts: Vec<_> = placed
        .iter()
        .map(|(mesh, place)| (&**mesh, *place))
        .collect();
    // The app stops this whole program when the answer isn't wanted any more.
    let Ok(report) = inspect(&parts, &settings, &|| Ok::<_, Infallible>(()));
    Ok(serde_json::to_value(report)?)
}

impl Report {
    /// Whether it only speaks of parts, pieces and triangles that exist. `triangles` says how many
    /// each part has.
    fn fits(&self, triangles: &[usize]) -> bool {
        let known = |part: usize, triangle: &u32| {
            let count = triangles.get(part);
            count.is_some_and(|count| (*triangle as usize) < *count)
        };
        let parts = self.parts.iter().enumerate().all(|(number, part)| {
            let mut pairs = part.trouble.pairs().flatten();
            let mut hanging = part.overhangs.iter();
            let mut starts = part.sections.iter().flat_map(|sections| &sections.starts);
            pairs.all(|face| known(number, face))
                && starts.all(|start| start.piece.is_none_or(|piece| piece < part.pieces.len()))
                && hanging.all(|overhang| {
                    overhang.piece < part.pieces.len()
                        && overhang.triangles.iter().all(|face| known(number, face))
                })
        });
        let pairs = self.pairs.iter().all(|pair| {
            let mut pairs = pair.trouble.pairs();
            pairs.all(|[a, b]| known(pair.parts[0], a) && known(pair.parts[1], b))
        });
        self.parts.len() == triangles.len() && parts && pairs
    }
}
