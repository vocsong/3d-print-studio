//! Reads any supported model file and writes what's in it as a scene and its files.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
    sync::Arc,
};
use studio_cad::Solid;
use studio_edit::build;
use studio_mesh::{
    Bounds, Image, MAX_MODEL_TRIANGLES, MAX_OBJECTS, Mesh, Model, Role, Source, Status, Transform,
    Unit, clean_name,
};
use studio_scene::{
    FORMAT, Filament, FileNotes, Finding, Import, LostPaint, Object, Plate, Recipe, Scene, Texture,
};
use studio_worker::{Failure, Output};

/// The largest model file. STEP files have a lower limit of their own.
pub const MAX_MODEL_BYTES: u64 = 512 * 1024 * 1024;
/// The name of the model file in the worker's folder.
pub(crate) const INPUT: &str = "input";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Stl,
    Step,
    ThreeMf,
    Glb,
    Gltf,
}

impl Format {
    /// Goes by the end of the file's name.
    pub fn of(file_name: &str) -> Option<Self> {
        let (name, kind) = file_name.rsplit_once('.')?;
        if name.is_empty() {
            return None;
        }
        match kind.to_ascii_lowercase().as_str() {
            "stl" => Some(Self::Stl),
            "step" | "stp" => Some(Self::Step),
            "3mf" => Some(Self::ThreeMf),
            "glb" => Some(Self::Glb),
            "gltf" => Some(Self::Gltf),
            _ => None,
        }
    }

    pub(crate) fn max_bytes(self) -> u64 {
        match self {
            Self::Step => studio_cad::MAX_FILE_BYTES as u64,
            _ => MAX_MODEL_BYTES,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Request {
    pub format: Format,
    pub file_name: String,
    /// Only STL files need it. The others say which unit they use.
    pub unit: Unit,
}

/// The worker's side of an import.
pub fn work(request: Value, folder: &Path, output: &mut Output) -> Result<Value, Failure> {
    let request: Request = serde_json::from_value(request)?;
    let input = fs::read(folder.join(INPUT))?;
    Ok(serde_json::to_value(read(&input, &request, output)?)?)
}

fn read(bytes: &[u8], request: &Request, output: &mut Output) -> Result<Scene<String>, Failure> {
    let mut scene = match request.format {
        Format::Stl => stl(bytes, request.unit, output)?,
        Format::Step => step(bytes, output)?,
        Format::ThreeMf => three_mf(Model::from_3mf(bytes).map_err(Failure::refused)?, output)?,
        Format::Glb => several(Model::from_glb(bytes).map_err(Failure::refused)?, output)?,
        Format::Gltf => several(Model::from_gltf(bytes).map_err(Failure::refused)?, output)?,
    };
    scene.imports[0].file_name.clone_from(&request.file_name);
    if request.format == Format::Step {
        // The solids of one file fit together, so they start out as one group.
        scene
            .objects
            .iter_mut()
            .for_each(|object| object.group = Some(1));
    }
    drop_single_groups(&mut scene.objects);
    if let (Format::Stl, [object]) = (request.format, &mut scene.objects[..]) {
        let name = request.file_name.rsplit_once('.');
        object.name = clean_name(name.map(|(name, _)| name), "Object");
    }
    Ok(scene)
}

/// The file's name without its ending.
pub(crate) fn title(file_name: &str) -> String {
    let name = file_name
        .rsplit_once('.')
        .map_or(file_name, |(name, _)| name);
    let name: String = name.trim().chars().take(120).collect();
    match name.trim_end() {
        "" => "Imported model".to_owned(),
        name => name.to_owned(),
    }
}

fn finding(feature: &str, status: Status, detail: &str) -> Finding {
    Finding {
        feature: feature.to_owned(),
        status,
        detail: detail.to_owned(),
    }
}

/// A scene with everything on one plate. Objects are numbered from 1.
fn on_one_plate(objects: Vec<Object<String>>, unit: &str, findings: Vec<Finding>) -> Scene<String> {
    let plate = Plate {
        id: "1".to_owned(),
        name: None,
        objects: objects.iter().map(|object| object.id).collect(),
    };
    Scene {
        format: FORMAT,
        objects,
        plates: vec![plate],
        filaments: Vec::new(),
        imports: vec![Import {
            file: None,
            file_name: String::new(),
            unit: unit.to_owned(),
            settings: BTreeMap::new(),
            findings,
            unread_parts: Vec::new(),
            origin: None,
        }],
    }
}

/// Parts of one thing in the file get the same number.
fn group_of(source: &Source) -> u32 {
    let number = match source {
        Source::Gltf { node, .. } => *node,
        Source::ThreeMf(assembly) => assembly.build,
    };
    number as u32 + 1
}

/// A group of one isn't a group.
fn drop_single_groups(objects: &mut [Object<String>]) {
    let mut sizes = BTreeMap::new();
    for group in objects.iter().filter_map(|object| object.group) {
        *sizes.entry(group).or_insert(0) += 1;
    }
    for object in objects {
        object.group = object.group.filter(|group| sizes[group] > 1);
    }
}

fn plain_object(position: usize, name: String, mesh: &Mesh, file: String) -> Object<String> {
    Object {
        id: position as u32 + 1,
        name,
        transform: Transform::IDENTITY,
        mesh: file,
        solid: None,
        report: mesh.report(),
        bounds: mesh.bounds(),
        role: Role::Model,
        printable: true,
        filament: None,
        colour: None,
        face_filaments: BTreeMap::new(),
        corner_colours: BTreeMap::new(),
        vendor_paint: BTreeMap::new(),
        vendor_role: None,
        support_paint: BTreeMap::new(),
        seam_paint: BTreeMap::new(),
        lost_paint: LostPaint::default(),
        size_unknown: false,
        recipe: None,
        texture: None,
        group: None,
        import: Some(0),
        source: None,
    }
}

fn stl(bytes: &[u8], unit: Unit, output: &mut Output) -> Result<Scene<String>, Failure> {
    let mesh = Mesh::from_stl(bytes, unit).map_err(Failure::refused)?;
    let mut findings = vec![finding(
        "units",
        Status::Transformed,
        "STL files don't say which unit they use, so Studio used the one you picked.",
    )];
    let file = output.put(&mesh.to_stl(), "stl")?;
    let object = plain_object(0, String::new(), &mesh, file);
    if object.report.volume.is_none() {
        findings.push(finding(
            "meshDefects",
            Status::Retained,
            "The shape has defects. They're listed, not repaired.",
        ));
    }
    let unit = match unit {
        Unit::Micron => "micron",
        Unit::Millimetre => "mm",
        Unit::Centimetre => "cm",
        Unit::Metre => "m",
        Unit::Inch => "inch",
        Unit::Foot => "ft",
    };
    Ok(on_one_plate(vec![object], unit, findings))
}

fn step(bytes: &[u8], output: &mut Output) -> Result<Scene<String>, Failure> {
    let solids = Solid::from_step(bytes).map_err(Failure::refused)?;
    if solids.len() > MAX_OBJECTS {
        return Err(Failure::refused("The file has more than 128 solids."));
    }
    let mut objects = Vec::with_capacity(solids.len());
    let mut triangles_left = MAX_MODEL_TRIANGLES;
    for (position, solid) in solids.iter().enumerate() {
        let surface = solid.mesh().map_err(Failure::refused)?;
        let triangles: Vec<_> = surface
            .triangles
            .iter()
            .map(|triangle| triangle.map(|corner| corner as u32))
            .collect();
        let mesh = Mesh::new(&surface.vertices, &triangles).map_err(Failure::refused)?;
        triangles_left = triangles_left
            .checked_sub(mesh.triangles().len())
            .ok_or_else(|| Failure::refused("The model needs more than 4,000,000 triangles."))?;
        let file = output.put(&mesh.to_stl(), "stl")?;
        let mut object = plain_object(position, format!("Solid {}", position + 1), &mesh, file);
        if object.report.volume.is_none() {
            return Err(Failure::refused(
                "One of the solids can't be turned into a closed shape.",
            ));
        }
        object.solid = Some(output.put(&solid.to_brep().map_err(Failure::refused)?, "brep")?);
        objects.push(object);
    }
    let findings = vec![
        finding(
            "nativeSolid",
            Status::Retained,
            "The exact shape is kept, with triangles for viewing and slicing.",
        ),
        finding(
            "assemblyFeatures",
            Status::Unsupported,
            "Solids keep their places. Their names, how they connect and the design history aren't read.",
        ),
        finding(
            "units",
            Status::Transformed,
            "The file's unit was converted to millimetres.",
        ),
    ];
    Ok(on_one_plate(objects, "embedded", findings))
}

/// A 3MF file. If Studio wrote it, the project comes back as it was.
fn three_mf(model: Model, output: &mut Output) -> Result<Scene<String>, Failure> {
    let ours = model.notes.is_some();
    let noted = noted(&model);
    let mut scene = several(model, output)?;
    let findings = &mut scene.imports[0].findings;
    let Some((noted, wrong)) = noted else {
        if ours {
            findings.push(finding(
                "studioNotes",
                Status::Unsupported,
                "Another program changed this file, so what only Studio knew about it is left out.",
            ));
        }
        return Ok(scene);
    };
    *findings = vec![finding(
        "studioNotes",
        Status::Retained,
        "Studio wrote this file, so its plates, filaments and paint are back as they were.",
    )];
    for name in wrong {
        let detail = format!("The dimensions of {name} don't give its shape, so they're left out.");
        findings.push(finding("dimensions", Status::Unsupported, &detail));
    }
    let positions: Vec<_> = noted.objects.iter().map(|object| object.mesh).collect();
    let files = noted.map_files(|_, position| {
        let object = scene.objects.get(position);
        object
            .map(|object| object.mesh.clone())
            .ok_or_else(|| Failure::refused("A shape is missing."))
    });
    let mut noted = files?;
    for (object, position) in noted.objects.iter_mut().zip(positions) {
        object.import = Some(0);
        object.source = scene.objects[position].source.take();
    }
    noted.imports = scene.imports;
    Ok(noted)
}

/// What Studio wrote about the project in this file, if it's still true, and the names of the parts
/// whose dimensions aren't.
///
/// Anyone can write notes like that, with the right fingerprint too. So they only count if they say
/// the same as the model about which shapes there are, where they are, and whether they print. Names
/// and colours can differ. They don't change what's printed.
fn noted(model: &Model) -> Option<(Scene<usize>, Vec<String>)> {
    let notes = model.notes.as_ref()?;
    let mut written: FileNotes = serde_json::from_slice(&notes.json).ok()?;
    let places = model.objects.iter();
    let places: Vec<_> = places.map(|o| (o.transform, o.printable)).collect();
    let usable = written.model == notes.model && written.tidy() && written.fits_places(&places);
    let mut scene = written.scene;
    let mut left: BTreeSet<_> = (0..model.objects.len()).collect();
    let fits = usable
        && scene.imports.is_empty()
        && scene.objects.iter().all(|object| {
            // Each shape in the file belongs to one object.
            left.remove(&object.mesh)
                && object.solid.is_none()
                && object.texture.is_none()
                && object.describes(&model.objects[object.mesh].mesh)
        })
        && left.is_empty()
        && scene.check().is_ok();
    if !fits {
        return None;
    }
    let mut wrong = Vec::new();
    for object in &mut scene.objects {
        let shape = &model.objects[object.mesh].mesh;
        let gives = |recipe: &Recipe| build(recipe).is_ok_and(|made| same_shape(&made, shape));
        if object.recipe.as_ref().is_some_and(|recipe| !gives(recipe)) {
            object.recipe = None;
            wrong.push(object.name.clone());
        }
    }
    Some((scene, wrong))
}

/// Whether two meshes are the same shape. Another computer, or another version of Studio, can round
/// a little differently. Where cuts nearly meet, that can also make a few tiny triangles more or less.
fn same_shape(one: &Mesh, other: &Mesh) -> bool {
    /// In millimetres.
    const ROOM: f64 = 0.01;
    if one == other {
        return true;
    }
    let volumes = [one, other].map(|mesh| mesh.report().volume.unwrap_or(0.0));
    let [count, others] = [one, other].map(|mesh| mesh.triangles().len());
    if count.abs_diff(others) > 8 + count / 50
        || (volumes[0] - volumes[1]).abs() > volumes[0] * 1e-4
    {
        return false;
    }
    let wide = |corner: &[f32; 3]| corner.map(f64::from);
    // Corners are sorted into small boxes, so only the ones in and around the same box are compared.
    let cell = |corner: [f64; 3]| corner.map(|part| (part / ROOM).floor() as i64);
    let near = |from: &Mesh, to: &Mesh| {
        let mut cells: HashMap<[i64; 3], Vec<[f64; 3]>> = HashMap::new();
        for corner in to.vertices().iter().map(wide) {
            cells.entry(cell(corner)).or_default().push(corner);
        }
        from.vertices().iter().map(wide).all(|corner| {
            let [x, y, z] = cell(corner);
            let around = (0..27).map(|n| [x + n % 3 - 1, y + n / 3 % 3 - 1, z + n / 9 - 1]);
            let mut others = around.filter_map(|cell| cells.get(&cell)).flatten();
            others.any(|other| {
                let away = (0..3).map(|axis| (corner[axis] - other[axis]).powi(2));
                away.sum::<f64>() <= ROOM * ROOM
            })
        })
    };
    near(one, other) && near(other, one)
}

/// Converts a file that can hold several objects.
fn several(model: Model, output: &mut Output) -> Result<Scene<String>, Failure> {
    // Copies of an object share one mesh or picture, so each is written once.
    let mut meshes: HashMap<*const Mesh, (String, studio_mesh::Report)> = HashMap::new();
    let mut images: HashMap<*const Image, String> = HashMap::new();
    let filament_id = |position: usize| position as u32 + 1;
    let mut objects = Vec::with_capacity(model.objects.len());
    for (position, object) in model.objects.iter().enumerate() {
        let key = Arc::as_ptr(&object.mesh);
        let (file, report) = match meshes.get(&key) {
            Some(done) => done.clone(),
            None => {
                let done = (
                    output.put(&object.mesh.to_stl(), "stl")?,
                    object.mesh.report(),
                );
                meshes.entry(key).or_insert(done).clone()
            }
        };
        let texture = match &object.texture {
            None => None,
            Some(texture) => {
                let key = Arc::as_ptr(&texture.image);
                let image = match images.get(&key) {
                    Some(done) => done.clone(),
                    None => {
                        let png = texture.image.to_png().ok_or_else(|| {
                            Failure::refused("A picture on the model can't be saved.")
                        })?;
                        images
                            .entry(key)
                            .or_insert(output.put(&png, "png")?)
                            .clone()
                    }
                };
                let corners = texture.corners.as_flattened().as_flattened().iter();
                let corners: Vec<u8> = corners.flat_map(|number| number.to_le_bytes()).collect();
                Some(Texture {
                    image,
                    corners: output.put(&corners, "uv")?,
                    sampler: texture.sampler,
                })
            }
        };
        let bounds: Bounds = object
            .mesh
            .placed_bounds(&object.transform)
            .map_err(Failure::refused)?;
        objects.push(Object {
            id: position as u32 + 1,
            name: object.name.clone(),
            transform: object.transform,
            mesh: file,
            solid: None,
            report,
            bounds,
            role: object.role,
            printable: object.printable,
            filament: object.filament.map(filament_id),
            colour: object.colour,
            face_filaments: object
                .face_filaments
                .iter()
                .map(|(face, filament)| (*face, filament_id(*filament)))
                .collect(),
            corner_colours: object
                .corner_colours
                .as_deref()
                .cloned()
                .unwrap_or_default(),
            vendor_paint: object
                .vendor_paint
                .iter()
                .map(|(face, paint)| {
                    let paint = paint.iter().map(|(k, v)| ((*k).to_owned(), v.clone()));
                    (*face, paint.collect())
                })
                .collect(),
            vendor_role: object.vendor_role.clone(),
            support_paint: BTreeMap::new(),
            seam_paint: BTreeMap::new(),
            lost_paint: LostPaint::default(),
            size_unknown: false,
            recipe: None,
            texture,
            group: Some(group_of(&object.source)),
            import: Some(0),
            source: Some(object.source.clone()),
        });
    }
    let plates = model.plates.into_iter().map(|plate| Plate {
        id: plate.id,
        name: plate.name,
        objects: plate
            .objects
            .iter()
            .map(|position| *position as u32 + 1)
            .collect(),
    });
    let filaments = model
        .filaments
        .into_iter()
        .enumerate()
        .map(|(position, filament)| Filament {
            id: filament_id(position),
            material: filament.material.to_owned(),
            name: filament.name,
            colour: filament.colour,
        });
    let settings = model.settings.into_iter();
    let findings = model
        .findings
        .iter()
        .map(|found| finding(&found.feature, found.status, found.detail));
    Ok(Scene {
        format: FORMAT,
        objects,
        plates: plates.collect(),
        filaments: filaments.collect(),
        imports: vec![Import {
            file: None,
            file_name: String::new(),
            unit: model.source_unit,
            settings: settings
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            findings: findings.collect(),
            unread_parts: model.unread_parts,
            origin: None,
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_scene::Base;

    /// Cuts that nearly meet can come out a little differently on another computer: with a corner
    /// more, right next to another one.
    #[test]
    fn a_tiny_triangle_more_is_still_the_same_shape() {
        let recipe = Recipe {
            base: Base::Block {
                width: 20.0,
                depth: 10.0,
                height: 5.0,
            },
            edges: None,
            holes: Vec::new(),
        };
        let block = build(&recipe).unwrap();
        // Moves along an edge from its start, and splits the two triangles that share it.
        let split = |away: f64| {
            let mut corners: Vec<[f64; 3]> = block
                .vertices()
                .iter()
                .map(|corner| corner.map(f64::from))
                .collect();
            let mut triangles = block.triangles().to_vec();
            let [from, to, _] = triangles[0];
            let ends = [from, to].map(|corner| corners[corner as usize]);
            let new = corners.len() as u32;
            let long = (0..3).map(|axis| (ends[1][axis] - ends[0][axis]).powi(2));
            let share = away / long.sum::<f64>().sqrt();
            corners.push(std::array::from_fn(|axis| {
                ends[0][axis] + (ends[1][axis] - ends[0][axis]) * share
            }));
            let mut all = Vec::new();
            for corners in triangles.drain(..) {
                let turns = [0, 1, 2].map(|start| [0, 1, 2].map(|n| corners[(start + n) % 3]));
                let shared =
                    |[a, b, _]: &[u32; 3]| [*a, *b] == [from, to] || [*a, *b] == [to, from];
                match turns.into_iter().find(shared) {
                    Some([a, b, c]) => all.extend([[a, new, c], [new, b, c]]),
                    None => all.push(corners),
                }
            }
            Mesh::new(&corners, &all).unwrap()
        };
        let near = split(0.002);
        assert_eq!(near.triangles().len(), block.triangles().len() + 2);
        assert!(near.report().watertight);
        assert!(same_shape(&block, &near) && same_shape(&near, &block));
        // Half a millimetre further there would be something to see.
        assert!(!same_shape(&block, &split(0.5)));
    }
}
