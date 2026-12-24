//! Filaments: which ones there are, which parts use them, and painting triangles.

use crate::{EditError, Editor, Result, need};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use studio_mesh::{Colour, Image, MAX_PAINTED, Mesh, Sampler, clean_name};
use studio_scene::{Filament, Force, MAX_FILAMENTS};

const LONGEST_NAME: usize = 120;
/// How many filaments a part can be brought down to at once. Bambu's AMS holds four.
pub const MAX_PALETTE: usize = 4;

/// What goes on a triangle, or comes off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paint {
    Filament(u32),
    /// Then it's printed like the rest of its part.
    NoFilament,
    Support(Force),
    NoSupport,
    Seam(Force),
    NoSeam,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub paint: Paint,
    /// By their numbers in the mesh.
    pub triangles: Vec<u32>,
}

fn words(text: &str, what: &str) -> Result<String> {
    let text = text.trim();
    let usable = text.chars().count() <= LONGEST_NAME && !text.chars().any(char::is_control);
    // The same as when it comes back from a file.
    let text = clean_name(usable.then_some(text), "");
    need(
        !text.is_empty(),
        &format!("The {what} needs 1 to 120 letters."),
    )?;
    Ok(text)
}

fn rgb(colour: &Colour) -> [f64; 3] {
    [0, 1, 2].map(|part| f64::from(colour[part]))
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
}

impl<F: Clone> Editor<'_, F> {
    fn filament(&self, id: u32) -> Result<&Filament> {
        let mut filaments = self.scene.filaments.iter();
        let found = filaments.find(|filament| filament.id == id);
        found.ok_or_else(|| EditError::new("That filament isn't there any more."))
    }

    fn palette(&self, ids: &[u32]) -> Result<Vec<Filament>> {
        let different: BTreeSet<_> = ids.iter().collect();
        need(
            (1..=MAX_PALETTE).contains(&ids.len()) && different.len() == ids.len(),
            "Pick one to four filaments.",
        )?;
        ids.iter().map(|id| self.filament(*id).cloned()).collect()
    }

    pub fn add_filament(
        &mut self,
        material: &str,
        name: Option<&str>,
        colour: Colour,
    ) -> Result<()> {
        need(
            self.scene.filaments.len() < MAX_FILAMENTS,
            "A project can have up to 256 filaments.",
        )?;
        let ids = self.scene.filaments.iter().map(|filament| filament.id);
        let filament = Filament {
            id: ids.max().unwrap_or(0) + 1,
            material: String::new(),
            name: None,
            colour,
        };
        self.scene.filaments.push(filament.clone());
        self.change_filament(&Filament {
            material: material.to_owned(),
            name: name.map(str::to_owned),
            ..filament
        })
    }

    /// Changes it everywhere it's used.
    pub fn change_filament(&mut self, new: &Filament) -> Result<()> {
        self.filament(new.id)?;
        let [red, green, blue, _] = new.colour;
        let new = Filament {
            id: new.id,
            material: words(&new.material, "material")?,
            name: new
                .name
                .as_ref()
                .map(|name| words(name, "name"))
                .transpose()?,
            // Nobody prints with half a filament.
            colour: [red, green, blue, 255],
        };
        for filament in &mut self.scene.filaments {
            if filament.id == new.id {
                filament.clone_from(&new);
            }
        }
        Ok(())
    }

    pub fn remove_filament(&mut self, id: u32) -> Result<()> {
        self.filament(id)?;
        let used = self.scene.objects.iter().any(|object| {
            object.filament == Some(id) || object.face_filaments.values().any(|used| *used == id)
        });
        need(
            !used,
            "Something still uses that filament. Give it another one first.",
        )?;
        self.scene.filaments.retain(|filament| filament.id != id);
        Ok(())
    }

    pub fn assign(&mut self, objects: &[u32], filament: Option<u32>) -> Result<()> {
        if let Some(id) = filament {
            self.filament(id)?;
        }
        for position in self.find(objects)? {
            self.scene.objects[position].filament = filament;
        }
        Ok(())
    }

    pub fn paint(&mut self, object: u32, strokes: &[Stroke]) -> Result<()> {
        let position = self.find(&[object])?[0];
        need(
            strokes.iter().any(|stroke| !stroke.triangles.is_empty()),
            "Paint something first.",
        )?;
        for stroke in strokes {
            if let Paint::Filament(id) = stroke.paint {
                self.filament(id)?;
            }
            let object = &mut self.scene.objects[position];
            let count = object.report.triangles;
            need(
                stroke
                    .triangles
                    .iter()
                    .all(|triangle| (*triangle as usize) < count),
                "That triangle isn't there.",
            )?;
            let triangles = stroke.triangles.iter().copied();
            match stroke.paint {
                Paint::Filament(id) => object.face_filaments.extend(triangles.map(|t| (t, id))),
                Paint::Support(force) => object.support_paint.extend(triangles.map(|t| (t, force))),
                Paint::Seam(force) => object.seam_paint.extend(triangles.map(|t| (t, force))),
                Paint::NoFilament => {
                    for t in triangles {
                        object.face_filaments.remove(&t);
                    }
                }
                Paint::NoSupport => {
                    for t in triangles {
                        object.support_paint.remove(&t);
                    }
                }
                Paint::NoSeam => {
                    for t in triangles {
                        object.seam_paint.remove(&t);
                    }
                }
            }
        }
        let guides = strokes
            .iter()
            .any(|stroke| matches!(stroke.paint, Paint::Support(_) | Paint::Seam(_)));
        if guides {
            self.tell("Support and seam paint stays in the project. Slicing doesn't use it yet.");
        }
        Ok(())
    }

    /// Gives every part and painted triangle the closest of these filaments. Another material
    /// only takes its place if `change_material` is true.
    pub fn reduce_filaments(
        &mut self,
        objects: &[u32],
        filaments: &[u32],
        use_colours: bool,
        change_material: bool,
    ) -> Result<()> {
        let palette = self.palette(filaments)?;
        let known: HashMap<u32, Filament> = {
            let all = self.scene.filaments.iter().cloned();
            all.map(|filament| (filament.id, filament)).collect()
        };
        let mut switched = BTreeSet::new();
        let mut found: HashMap<(Vec<Colour>, Option<u32>), u32> = HashMap::new();
        let mut nearest = |colours: &[Colour], from: Option<u32>| -> Result<u32> {
            if let Some(known) = found.get(&(colours.to_vec(), from)) {
                return Ok(*known);
            }
            let material = from.map(|id| known[&id].material.to_lowercase());
            let material = material.filter(|material| material != "unknown");
            let fits = |filament: &&Filament| {
                let same = |material: &String| filament.material.to_lowercase() == *material;
                change_material || material.as_ref().is_none_or(same)
            };
            let middle: [f64; 3] = std::array::from_fn(|part| {
                let sum: f64 = colours.iter().map(|colour| f64::from(colour[part])).sum();
                sum / colours.len() as f64
            });
            let away = |filament: &Filament| distance(rgb(&filament.colour), middle);
            // The first one wins if two are as close.
            let best = palette
                .iter()
                .filter(fits)
                .min_by(|a, b| away(a).total_cmp(&away(b)));
            let best = best.ok_or_else(|| {
                EditError::new(
                    "None of these filaments is the same material. Pick one that is, or allow \
                     another material.",
                )
            })?;
            if let (Some(material), Some(from)) = (&material, from)
                && best.material.to_lowercase() != *material
            {
                switched.insert((from, best.id));
            }
            found.insert((colours.to_vec(), from), best.id);
            Ok(best.id)
        };
        for position in self.find(objects)? {
            let object = &mut self.scene.objects[position];
            if let Some(id) = object.filament {
                object.filament = Some(nearest(&[known[&id].colour], Some(id))?);
            } else if let Some(colour) = object.colour.filter(|_| use_colours) {
                object.filament = Some(nearest(&[colour], None)?);
            }
            for filament in object.face_filaments.values_mut() {
                *filament = nearest(&[known[filament].colour], Some(*filament))?;
            }
            if use_colours {
                for (face, colours) in &object.corner_colours {
                    if !object.face_filaments.contains_key(face) {
                        object.face_filaments.insert(*face, nearest(colours, None)?);
                    }
                }
            }
        }
        for (from, to) in switched {
            let label = |id: u32| {
                let filament = &known[&id];
                match &filament.name {
                    Some(name) => format!("{name} ({})", filament.material),
                    None => filament.material.clone(),
                }
            };
            self.warn(format!(
                "What was {} becomes {}, another material.",
                label(from),
                label(to)
            ));
        }
        Ok(())
    }

    /// Paints each triangle with the filament that's closest to the picture on it. Triangles that
    /// have paint keep it.
    pub fn paint_from_picture(&mut self, object: u32, filaments: &[u32]) -> Result<()> {
        let position = self.find(&[object])?[0];
        let object = &self.scene.objects[position];
        let texture = object
            .texture
            .clone()
            .ok_or_else(|| EditError::new("There's no picture on this part."))?;
        need(
            object.lost_paint.is_empty(),
            "This part lost some paint. Say that's fine first.",
        )?;
        let palette = self.palette(filaments)?;
        let families: BTreeSet<_> = palette.iter().map(Filament::family).collect();
        need(
            families.len() == 1 && !families.contains(&None),
            "Pick filaments of one material, such as PLA.",
        )?;
        let used = object.filament.iter().chain(object.face_filaments.values());
        need(
            used.copied().all(|id| filaments.contains(&id)),
            "Also pick the filaments this part uses already. Nothing here replaces them.",
        )?;
        need(
            object.report.triangles <= MAX_PAINTED,
            "The part has too many triangles for this. Simplify it to 30,000 first.",
        )?;
        let (file, painted) = (object.mesh.clone(), object.face_filaments.clone());
        let mesh = self.workshop.mesh(&file)?;
        let picture = self.workshop.bytes(&texture.image)?;
        let corners = self.workshop.bytes(&texture.corners)?;
        let seen = Seen::new(&picture, &corners, texture.sampler, mesh.triangles().len())?;
        let flat = flat_triangles(&mesh);
        let (mut added, mut unclear) = (BTreeMap::new(), 0usize);
        for triangle in 0..mesh.triangles().len() as u32 {
            if painted.contains_key(&triangle) || flat[triangle as usize] {
                continue;
            }
            match seen.closest(triangle as usize, &palette) {
                Some(id) => drop(added.insert(triangle, id)),
                None => unclear += 1,
            }
        }
        need(
            !added.is_empty(),
            "No triangle clearly matches one of these filaments. Paint it by hand instead.",
        )?;
        self.tell(format!(
            "{} of {} triangles got a filament from the picture.",
            added.len(),
            mesh.triangles().len()
        ));
        if unclear > 0 {
            self.tell(format!(
                "{unclear} were left alone, because the picture has several colours there."
            ));
        }
        self.scene.objects[position].face_filaments.extend(added);
        Ok(())
    }

    pub fn accept_size(&mut self, objects: &[u32]) -> Result<()> {
        for position in self.find(objects)? {
            self.scene.objects[position].size_unknown = false;
        }
        Ok(())
    }

    pub fn forget_lost_paint(&mut self, objects: &[u32]) -> Result<()> {
        for position in self.find(objects)? {
            self.scene.objects[position].lost_paint = Default::default();
        }
        Ok(())
    }
}

fn flat_triangles(mesh: &Mesh) -> Vec<bool> {
    let flat = |corners: [[f32; 3]; 3]| {
        let [a, b, c] = corners.map(|corner| corner.map(f64::from));
        let side = |to: [f64; 3]| [0, 1, 2].map(|axis| to[axis] - a[axis]);
        let ([x, y, z], [i, j, k]) = (side(b), side(c));
        let across = [y * k - z * j, z * i - x * k, x * j - y * i];
        across.iter().map(|part| part * part).sum::<f64>().sqrt() <= 1e-12
    };
    mesh.corners().map(flat).collect()
}

/// A picture, and where it sits on each triangle.
struct Seen {
    image: Image,
    /// Six numbers a triangle.
    places: Vec<f64>,
    sampler: Sampler,
}

impl Seen {
    fn new(picture: &[u8], corners: &[u8], sampler: Sampler, triangles: usize) -> Result<Self> {
        let damaged = || EditError::new("The picture on this part is damaged.");
        let image = Image::from_png(picture).ok_or_else(damaged)?;
        let (numbers, rest) = corners.as_chunks::<4>();
        if !rest.is_empty() || numbers.len() != triangles * 6 {
            return Err(damaged());
        }
        let places = numbers
            .iter()
            .map(|bytes| f64::from(f32::from_le_bytes(*bytes)));
        Ok(Self {
            image,
            places: places.collect(),
            sampler,
        })
    }

    fn colour(&self, across: f64, down: f64) -> [f64; 3] {
        let pixel = |place: f64, wrap: Option<u32>, size: usize| {
            const CLAMP: u32 = 33071;
            const MIRROR: u32 = 33648;
            let place = match wrap {
                Some(CLAMP) => place.clamp(0.0, 1.0),
                Some(MIRROR) => 1.0 - (place.rem_euclid(2.0) - 1.0).abs(),
                _ => place.rem_euclid(1.0),
            };
            ((place * size as f64) as usize).min(size - 1)
        };
        let (width, height) = (self.image.width as usize, self.image.height as usize);
        let x = pixel(across, self.sampler.wrap_s, width);
        let y = pixel(down, self.sampler.wrap_t, height);
        let start = (y * width + x) * 3;
        [0, 1, 2].map(|part| f64::from(self.image.rgb[start + part]))
    }

    /// The filament for a triangle, if its middle and three spots near its corners agree.
    fn closest(&self, triangle: usize, palette: &[Filament]) -> Option<u32> {
        const SPOTS: [[f64; 3]; 4] = [
            [1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
            [0.6, 0.2, 0.2],
            [0.2, 0.6, 0.2],
            [0.2, 0.2, 0.6],
        ];
        let corners = &self.places[triangle * 6..][..6];
        let mut found = None;
        for spot in SPOTS {
            let place = |part: usize| {
                (0..3)
                    .map(|corner| spot[corner] * corners[corner * 2 + part])
                    .sum::<f64>()
            };
            let colour = self.colour(place(0), place(1));
            let away: Vec<f64> = palette
                .iter()
                .map(|filament| distance(rgb(&filament.colour), colour))
                .collect();
            let least = away.iter().copied().fold(f64::INFINITY, f64::min);
            let mut closest = away.iter().enumerate().filter(|(_, away)| **away == least);
            let (Some((first, _)), None) = (closest.next(), closest.next()) else {
                return None;
            };
            if found.is_some_and(|found| found != first) {
                return None;
            }
            found = Some(first);
        }
        found.map(|position| palette[position].id)
    }
}
