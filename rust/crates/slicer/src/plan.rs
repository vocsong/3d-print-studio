//! Whether a plate can be sliced, and what the print would leave out.

use crate::{
    archive::fits,
    engine::{Profile, ROOM},
    input::MAX_TRIANGLES,
};
use std::collections::{BTreeMap, BTreeSet};
use studio_mesh::{Role, Status};
use studio_scene::{Object, Plate, Scene, listed};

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

/// Something about a part that has to be changed first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Obstacle {
    NotOrdinary,
    Painted,
    LostPaint,
    UnknownSize,
    Open,
    TooHigh,
    OffTheBed,
}

impl Obstacle {
    /// The same sentence for one part and for several.
    fn say(self, names: &str, several: bool) -> String {
        let (is, was, they, them) = if several {
            ("are", "were", "they", "them")
        } else {
            ("is", "was", "it", "it")
        };
        match self {
            Self::NotOrdinary => format!(
                "{names} {is}n't ordinary, and Studio can't slice such parts. Remove {them}, or {}",
                lower(ELSEWHERE)
            ),
            Self::Painted => {
                format!("{names} {is} painted. Studio can't slice that yet. {ELSEWHERE}")
            }
            Self::LostPaint => format!(
                "Paint on {names} was lost when the shape changed. Pick {them} and say that's fine."
            ),
            Self::UnknownSize => format!(
                "{names} {was} generated, and nobody has said how large {they} should be. Pick \
                 {them} and set the size."
            ),
            Self::Open => format!("{names} {is}n't closed. Repair {them} first."),
            Self::TooHigh => format!("{names} {is} higher than the printer can print."),
            Self::OffTheBed => format!("{names} {is}n't completely over the bed. Move {them}."),
        }
    }
}

/// What's wrong with one part.
fn obstacles_of<F>(part: &Object<F>) -> Vec<Obstacle> {
    if part.vendor_role.is_some() || part.role != Role::Model {
        return vec![Obstacle::NotOrdinary];
    }
    let high = part.bounds.size()[2] > ROOM[2];
    [
        (
            part.painted() > 0 || !part.vendor_paint.is_empty(),
            Obstacle::Painted,
        ),
        (!part.lost_paint.is_empty(), Obstacle::LostPaint),
        (part.size_unknown, Obstacle::UnknownSize),
        (part.report.volume.is_none(), Obstacle::Open),
        (high, Obstacle::TooHigh),
        (!high && !fits(&part.bounds), Obstacle::OffTheBed),
    ]
    .into_iter()
    .filter_map(|(wrong, obstacle)| wrong.then_some(obstacle))
    .collect()
}

/// Everything that has to be changed before this plate can be sliced with these settings.
pub fn obstacles<F>(scene: &Scene<F>, plate: &Plate, profile: &Profile) -> Vec<String> {
    let parts = parts(scene, plate);
    if parts.is_empty() {
        return vec!["There's nothing to print on this plate.".to_owned()];
    }
    let mut wrong: BTreeMap<Obstacle, Vec<String>> = BTreeMap::new();
    for part in &parts {
        let mut name: String = part.name.chars().take(NAME).collect();
        if name.len() < part.name.len() {
            name.push('…');
        }
        for obstacle in obstacles_of(part) {
            wrong.entry(obstacle).or_default().push(name.clone());
        }
    }
    let wrong = wrong.into_iter();
    let mut found: Vec<_> = wrong
        .map(|(obstacle, names)| obstacle.say(&listed(&names), names.len() > 1))
        .collect();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::made_up;
    use studio_mesh::{Bounds, Report, Transform};
    use studio_scene::{Filament, Force, LostPaint};

    fn part(id: u32, name: &str) -> Object<i64> {
        Object {
            id,
            name: name.to_owned(),
            transform: Transform::IDENTITY,
            mesh: 0,
            solid: None,
            report: Report {
                triangles: 12,
                vertices: 8,
                components: 1,
                degenerate: 0,
                boundary_edges: 0,
                non_manifold_edges: 0,
                watertight: true,
                winding_consistent: true,
                volume: Some(1000.0),
            },
            bounds: Bounds {
                min: [10.0, 10.0, 0.0],
                max: [20.0, 20.0, 10.0],
            },
            role: Role::Model,
            printable: true,
            filament: Some(1),
            colour: None,
            face_filaments: BTreeMap::new(),
            support_paint: BTreeMap::new(),
            seam_paint: BTreeMap::new(),
            corner_colours: BTreeMap::new(),
            vendor_paint: BTreeMap::new(),
            vendor_role: None,
            lost_paint: LostPaint::default(),
            size_unknown: false,
            recipe: None,
            texture: None,
            group: None,
            import: None,
            source: None,
        }
    }

    /// One plate with two parts of PLA.
    fn scene() -> Scene<i64> {
        let mut scene = Scene::blank();
        let filament = |id: u32, material: &str| Filament {
            id,
            material: material.to_owned(),
            name: None,
            colour: [0, 0, 0, 255],
        };
        scene.filaments = vec![
            filament(1, "PLA"),
            filament(2, "PETG"),
            filament(3, "pla silk"),
        ];
        scene.objects = vec![part(1, "Cube"), part(2, "Lid")];
        scene.plates[0].objects = vec![1, 2];
        scene
    }

    fn problems(change: fn(&mut Scene<i64>)) -> Vec<String> {
        let mut scene = scene();
        change(&mut scene);
        obstacles(&scene, &scene.plates[0], &made_up("PLA"))
    }

    #[test]
    fn a_plain_plate_can_be_sliced() {
        let scene = scene();
        let (plate, pla) = (&scene.plates[0], made_up("PLA"));
        assert_eq!(obstacles(&scene, plate, &pla), [""; 0]);
        assert_eq!(left_out(&scene, plate, &pla), [""; 0]);
        assert_eq!(material(&scene, plate), Some("PLA"));
        // Parts that are switched off don't count, whatever is wrong with them.
        let off = problems(|scene| {
            scene.objects[1].printable = false;
            scene.objects[1].report.volume = None;
        });
        assert_eq!(off, [""; 0]);
    }

    #[test]
    fn everything_in_the_way_is_listed_at_once() {
        let all = problems(|scene| {
            scene.objects[0].bounds.min[0] = -1.0;
            scene.objects[0].report.volume = None;
            scene.objects[1].face_filaments = BTreeMap::from([(3, 2)]);
        });
        assert_eq!(
            all,
            [
                "Lid is painted. Studio can't slice that yet. Export a 3MF and slice it in Bambu \
                 Studio.",
                "Cube isn't closed. Repair it first.",
                "Cube isn't completely over the bed. Move it.",
            ]
        );
        // Several parts with the same trouble share a line.
        let mut scene = scene();
        for part in &mut scene.objects {
            part.report.volume = None;
        }
        let said = |scene: &Scene<i64>| obstacles(scene, &scene.plates[0], &made_up("PLA"));
        assert_eq!(
            said(&scene),
            ["Cube and Lid aren't closed. Repair them first."]
        );
        for id in 3..9 {
            let mut more = part(id, "More");
            more.report.volume = None;
            scene.objects.push(more);
            scene.plates[0].objects.push(id);
        }
        assert_eq!(
            said(&scene),
            ["Cube, Lid and 6 more parts aren't closed. Repair them first."]
        );
        let one = |change: fn(&mut Scene<i64>), words: &str| {
            let found = problems(change);
            assert!(found.len() == 1 && found[0].contains(words), "{found:?}");
        };
        one(|scene| scene.plates[0].objects.clear(), "nothing to print");
        one(
            |scene| scene.objects[0].bounds.max[2] = 300.0,
            "higher than the printer",
        );
        one(
            |scene| scene.objects[0].seam_paint = BTreeMap::from([(0, Force::Block)]),
            "painted",
        );
        one(
            |scene| scene.objects[0].lost_paint.colours = 3,
            "Paint on Cube was lost",
        );
        one(
            |scene| scene.objects[0].size_unknown = true,
            "Cube was generated, and nobody has said how large it should be.",
        );
        one(
            |scene| {
                scene.objects[0].printable = false;
                scene.objects[0].vendor_role = Some("modifier_part".to_owned());
            },
            "isn't ordinary",
        );
        one(
            |scene| scene.objects[0].role = Role::Support,
            "isn't ordinary",
        );
        one(
            |scene| scene.objects[0].filament = Some(2),
            "several filaments",
        );
        one(
            |scene| scene.objects[0].filament = None,
            "several filaments",
        );
        one(
            |scene| {
                for part in &mut scene.objects {
                    part.filament = Some(2);
                }
            },
            "The parts are PETG, but these settings are for PLA.",
        );
        one(
            |scene| scene.objects[0].report.triangles = MAX_TRIANGLES,
            "too detailed",
        );
        let long = problems(|scene| {
            scene.objects[0].name = "é".repeat(90);
            scene.objects[0].report.volume = None;
        });
        assert!(long[0].starts_with(&format!("{}… isn't", "é".repeat(NAME))));
    }

    #[test]
    fn what_the_print_leaves_out_is_said_first() {
        let mut scene = scene();
        for part in &mut scene.objects {
            part.filament = Some(3);
            part.colour = Some([1, 2, 3, 255]);
        }
        let pla = made_up("PLA");
        let said = |scene: &Scene<i64>| left_out(scene, &scene.plates[0], &pla);
        // The filament's colour shows, so the file's colours aren't missed.
        assert_eq!(
            said(&scene),
            ["pla silk is sliced with the settings for PLA Basic."]
        );
        assert_eq!(obstacles(&scene, &scene.plates[0], &pla), [""; 0]);
        for part in &mut scene.objects {
            part.filament = None;
        }
        assert_eq!(
            said(&scene),
            ["Colours and pictures from the file aren't printed."]
        );
    }
}
