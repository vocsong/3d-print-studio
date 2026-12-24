//! Changes that a language model suggests. It hears what can be done and how large the picked parts
//! are, but no names and no shapes. Whatever it answers is only ever turned into an ordinary edit,
//! which is tried out and shown like any other.

use crate::{Axis, Blocks, Edit, How, Side};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, fmt::Write as _};
use studio_mesh::Colour;
use studio_scene::{Base, Edges, Recipe, Scene};

/// How many steps one suggestion can have.
const MOST_STEPS: usize = 8;
/// Rows of blocks in a letter.
const LETTER: f64 = 7.0;
/// How far a cut goes past a surface, so nothing thin stays behind.
const PAST: f64 = 0.01;
/// How far raised letters reach into the part, so they hold on to it.
const HOLD: f64 = 0.1;
/// The same for a base.
const HOLD_BASE: f64 = 0.2;

/// What the model is asked to do.
pub const TASK: &str = r##"You help somebody change parts for 3D printing. Answer with exactly one JSON object and nothing else. It's one of the forms below, or {"do":"several","steps":[...]} with 2 to 8 of them, done in order.

Lengths are in millimetres and angles in degrees. X goes to the right, Y to the back and Z up. The bed is at Z = 0, and its front left corner is at 0, 0. Places are on the bed, not on a part. "part" and "parts" are numbers of the picked parts. Write plain numbers, never sums. Every field is needed unless it says optional.

{"do":"move","parts":[1],"by":[x,y,z]}
{"do":"turn","parts":[1],"degrees":[x,y,z]} around its own middle, first around X, then Y, then Z
{"do":"resize","parts":[1],"factors":[x,y,z]} 1 leaves a direction as it is
{"do":"mirror","parts":[1],"axis":"x"} or "y" or "z"
{"do":"drop_to_bed","parts":[1]}
{"do":"centre","parts":[1]} in the middle of the bed
{"do":"arrange"} puts everything on the bed next to each other
{"do":"copy","parts":[1],"by":[x,y,z]} by is how far the copy is from the original
{"do":"delete","parts":[1]}
{"do":"group","parts":[1,2]}
{"do":"ungroup","parts":[1]}
{"do":"create","shape":SHAPE,"at":[x,y,z],"edges":EDGES} makes a new part. at is its lowest front left corner. edges is optional and only for a block
{"do":"reshape","part":1,"shape":SHAPE,"edges":EDGES} only for a part that comes with a shape. Use the same kind of shape. edges is optional and only for a block
{"do":"cut","part":1,"point":[x,y,z],"direction":[x,y,z],"keep":"both"} cuts along the plane through point. "front" keeps only the side that direction points to, "back" the other one
{"do":"split","part":1} makes separate pieces parts of their own
{"do":"combine","parts":[1,2],"how":"join"} or "subtract" for the first without the others, or "overlap"
{"do":"drill","part":1,"start":[x,y,z],"direction":[x,y,z],"diameter":d,"depth":d} start is where the drill enters
{"do":"cut_box","part":1,"corner":[x,y,z],"size":[x,y,z]} cuts out a block. corner is its lowest front left corner
{"do":"add_base","part":1,"thickness":t,"margin":m} puts a plate under it that sticks out by margin
{"do":"add_text","text":"ABC","at":[x,y,z],"height":h,"depth":d,"part":1,"sink":false} letters lie flat and are read from above. at is their front left corner on top of the part, or on the bed. They stick out by depth, or go into the part by depth if sink is true. part and sink are optional: without a part the letters are a new one
{"do":"repair","part":1}
{"do":"simplify","part":1,"tolerance":t} makes fewer triangles, at most t off
{"do":"print_with","parts":[1],"filament":1}
{"do":"add_filament","material":"PLA","colour":"#A4EDCD"}
{"do":"nothing","why":"a short reason"} if none of these does what's asked, or if it isn't clear what's meant

SHAPE is one of
{"shape":"block","width":w,"depth":d,"height":h}
{"shape":"cylinder","diameter":d,"height":h}
{"shape":"sphere","diameter":d}
{"shape":"open_box","width":w,"depth":d,"height":h,"wall":t}
{"shape":"tray","width":w,"depth":d,"height":h,"wall":t,"dividers":n}
{"shape":"bracket","width":w,"depth":d,"height":h,"wall":t,"hole":d}
{"shape":"spacer","diameter":d,"hole":d,"height":h}
{"shape":"mounting_plate","width":w,"depth":d,"height":h,"hole":d,"inset":i}
{"shape":"label","width":w,"depth":d,"height":h,"hole":d,"inset":i}
{"shape":"fit_test","peg":d,"clearance":c}
EDGES is {"kind":"round","size":r} or {"kind":"bevel","size":s}"##;

type Point = [f64; 3];

/// What a model can suggest. Parts are numbered from 1, in the order they were described.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Several {
        steps: Vec<Step>,
    },
    Move {
        parts: Vec<usize>,
        by: Point,
    },
    Turn {
        parts: Vec<usize>,
        degrees: Point,
    },
    Resize {
        parts: Vec<usize>,
        factors: Point,
    },
    Mirror {
        parts: Vec<usize>,
        axis: Axis,
    },
    DropToBed {
        parts: Vec<usize>,
    },
    Centre {
        parts: Vec<usize>,
    },
    Arrange {},
    Copy {
        parts: Vec<usize>,
        by: Point,
    },
    Delete {
        parts: Vec<usize>,
    },
    Group {
        parts: Vec<usize>,
    },
    Ungroup {
        parts: Vec<usize>,
    },
    Create {
        shape: Base,
        at: Point,
        #[serde(default)]
        edges: Option<Edges>,
    },
    Reshape {
        part: usize,
        shape: Base,
        #[serde(default)]
        edges: Option<Edges>,
    },
    Cut {
        part: usize,
        point: Point,
        direction: Point,
        keep: Side,
    },
    Split {
        part: usize,
    },
    Combine {
        parts: Vec<usize>,
        how: How,
    },
    Drill {
        part: usize,
        start: Point,
        direction: Point,
        diameter: f64,
        depth: f64,
    },
    CutBox {
        part: usize,
        corner: Point,
        size: Point,
    },
    AddBase {
        part: usize,
        thickness: f64,
        margin: f64,
    },
    AddText {
        text: String,
        at: Point,
        height: f64,
        depth: f64,
        #[serde(default)]
        part: Option<usize>,
        #[serde(default)]
        sink: bool,
    },
    Repair {
        part: usize,
    },
    Simplify {
        part: usize,
        tolerance: f64,
    },
    PrintWith {
        parts: Vec<usize>,
        filament: u32,
    },
    AddFilament {
        material: String,
        colour: String,
    },
    Nothing {
        why: String,
    },
}

/// A change that was suggested, and what it does in words.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub edit: Edit,
    /// One line for each step.
    pub steps: Vec<String>,
}

/// Where a suggestion is for.
#[derive(Debug, Clone, Copy)]
pub struct Table<'a> {
    /// The parts that were described, in the same order.
    pub picked: &'a [u32],
    pub plate: &'a str,
    /// How wide, deep and high the printer can print.
    pub bed: Point,
    /// Around parts, and along the edge of the bed, when arranging.
    pub gap: f64,
    pub margin: f64,
}

/// Such as `#A4EDCD`.
fn hex([red, green, blue, _]: Colour) -> String {
    format!("#{red:02X}{green:02X}{blue:02X}")
}

fn from_hex(text: &str) -> Option<Colour> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some([red, green, blue, 255])
}

/// To a thousandth of a millimetre. More would only be noise.
fn short(number: f64) -> f64 {
    (number * 1000.0).round() / 1000.0 + 0.0
}

fn tidy(place: Point) -> Point {
    place.map(short)
}

/// Everything the model hears besides [`TASK`]: the user's words, and for each picked part how large
/// it is, where, and how it was made.
pub fn question<F>(scene: &Scene<F>, table: &Table<'_>, words: &str) -> Value {
    let object = |id: &u32| scene.objects.iter().find(|object| object.id == *id);
    let parts = table.picked.iter().enumerate().filter_map(|(at, id)| {
        let object = object(id)?;
        let recipe = object.recipe.as_ref();
        let made = match (recipe, &object.solid) {
            (Some(_), _) => "from dimensions",
            (None, Some(_)) => "in a CAD program",
            (None, None) => "as a mesh",
        };
        Some(json!({
            "part": at + 1,
            "made": made,
            "lowest": tidy(object.bounds.min),
            "highest": tidy(object.bounds.max),
            "shape": recipe.map(|recipe| &recipe.base),
            "filament": object.filament,
        }))
    });
    let filaments = scene.filaments.iter().map(|filament| {
        json!({
            "filament": filament.id,
            // The user can write anything in there, such as where they bought it.
            "material": filament.family().unwrap_or("other"),
            "colour": hex(filament.colour),
        })
    });
    json!({
        "asked": words.trim(),
        "bed": table.bed,
        "parts": parts.collect::<Vec<_>>(),
        "filaments": filaments.collect::<Vec<_>>(),
    })
}

/// Turns an answer into an edit, or says why that isn't possible. The edit still has to be tried.
pub fn read<F>(answer: &Value, scene: &Scene<F>, table: &Table<'_>) -> Result<Suggestion, String> {
    let step: Step = serde_json::from_value(answer.clone()).map_err(|_| {
        "The answer wasn't a change that Studio can make. Try to say it more precisely.".to_owned()
    })?;
    let all = match step {
        Step::Several { steps } => steps,
        step => vec![step],
    };
    if !(1..=MOST_STEPS).contains(&all.len()) {
        return Err("That would be too many changes at once. Ask for less.".to_owned());
    }
    let (mut steps, mut edits) = (Vec::new(), Vec::new());
    for step in all {
        steps.push(step.words());
        edits.extend(step.edits(scene, table)?);
    }
    let edit = if edits.len() == 1 {
        edits.remove(0)
    } else {
        Edit::Several { edits }
    };
    Ok(Suggestion { edit, steps })
}

/// Numbers of parts as the user can count them, such as `parts 1 and 3`.
fn listed(parts: &[usize]) -> String {
    match parts {
        [one] => format!("part {one}"),
        [first @ .., last] => {
            let first: Vec<_> = first.iter().map(ToString::to_string).collect();
            format!("parts {} and {last}", first.join(", "))
        }
        [] => "no part".to_owned(),
    }
}

fn numbers(numbers: Point) -> String {
    let [x, y, z] = numbers.map(short);
    format!("{x}, {y}, {z}")
}

impl Step {
    /// What it would do. The numbers are there because a preview doesn't show them.
    fn words(&self) -> String {
        match self {
            Self::Several { .. } | Self::Nothing { .. } => String::new(),
            Self::Move { parts, by } => format!("Move {} by {} mm", listed(parts), numbers(*by)),
            Self::Turn { parts, degrees } => {
                format!("Turn {} by {}°", listed(parts), numbers(*degrees))
            }
            Self::Resize { parts, factors } => {
                format!(
                    "Make {} {} times as large",
                    listed(parts),
                    numbers(*factors)
                )
            }
            Self::Mirror { parts, axis } => format!("Mirror {} along {axis:?}", listed(parts)),
            Self::DropToBed { parts } => format!("Put {} on the bed", listed(parts)),
            Self::Centre { parts } => format!("Put {} in the middle of the bed", listed(parts)),
            Self::Arrange {} => "Arrange the plate".to_owned(),
            Self::Copy { parts, by } => {
                format!("Copy {}, {} mm further", listed(parts), numbers(*by))
            }
            Self::Delete { parts } => format!("Delete {}", listed(parts)),
            Self::Group { parts } => format!("Group {}", listed(parts)),
            Self::Ungroup { parts } => format!("Take the group of {} apart", listed(parts)),
            Self::Create { shape, at, edges } => {
                format!("Make {} at {}", made(shape, edges.as_ref()), numbers(*at))
            }
            Self::Reshape { part, shape, edges } => {
                format!("Change part {part} to {}", made(shape, edges.as_ref()))
            }
            Self::Cut {
                part, point, keep, ..
            } => {
                let keep = match keep {
                    Side::Both => "keep both sides",
                    Side::Front | Side::Back => "keep one side",
                };
                format!("Cut part {part} at {}, and {keep}", numbers(*point))
            }
            Self::Split { part } => format!("Split part {part} into its pieces"),
            Self::Combine { parts, how } => match how {
                How::Join => format!("Join {}", listed(parts)),
                How::Subtract => {
                    let (first, others) = parts.split_first().unwrap_or((&0, &[]));
                    format!("Cut {} out of part {first}", listed(others))
                }
                How::Overlap => format!("Keep only where {} overlap", listed(parts)),
            },
            Self::Drill {
                part,
                start,
                diameter,
                depth,
                ..
            } => format!(
                "Drill a hole in part {part} at {}, {} mm wide and {} mm deep",
                numbers(*start),
                short(*diameter),
                short(*depth)
            ),
            Self::CutBox { part, corner, size } => format!(
                "Cut an opening of {} mm in part {part} at {}",
                numbers(*size),
                numbers(*corner)
            ),
            Self::AddBase {
                part,
                thickness,
                margin,
            } => format!(
                "Put a base of {} mm under part {part} that sticks out by {} mm",
                short(*thickness),
                short(*margin)
            ),
            Self::AddText {
                text, height, sink, ..
            } => {
                let how = if *sink { "Cut in" } else { "Add" };
                format!("{how} the text “{text}”, {} mm high", short(*height))
            }
            Self::Repair { part } => format!("Repair part {part}"),
            Self::Simplify { part, tolerance } => {
                format!("Simplify part {part}, at most {} mm off", short(*tolerance))
            }
            Self::PrintWith { parts, filament } => {
                format!("Print {} with filament {filament}", listed(parts))
            }
            Self::AddFilament { material, .. } => format!("Add a filament: {material}"),
        }
    }

    fn edits<F>(self, scene: &Scene<F>, table: &Table<'_>) -> Result<Vec<Edit>, String> {
        let object = |id: u32| scene.objects.iter().find(|object| object.id == id);
        let one = |part: usize| {
            let known = part.checked_sub(1).and_then(|at| table.picked.get(at));
            let known = known.copied();
            known.ok_or_else(|| "It's about a part that you didn't pick.".to_owned())
        };
        let all = |parts: Vec<usize>| {
            let mut seen = HashSet::new();
            if parts.is_empty() || !parts.iter().all(|part| seen.insert(*part)) {
                return Err("It isn't clear which parts it means.".to_owned());
            }
            parts.into_iter().map(one).collect::<Result<Vec<u32>, _>>()
        };
        let recipe = |base: Base, edges: Option<Edges>| Recipe {
            edges,
            ..Recipe::new(base)
        };
        let plate = table.plate.to_owned();
        let edit = match self {
            Self::Several { .. } => return Err("That's too complicated. Ask for less.".to_owned()),
            Self::Nothing { why } => {
                let why: String = why.chars().filter(|c| !c.is_control()).take(300).collect();
                let why = why.trim();
                return Err(if why.is_empty() {
                    "It has no suggestion for that.".to_owned()
                } else {
                    format!("It has no suggestion for that: {why}")
                });
            }
            Self::Move { parts, by } => Edit::Move {
                objects: all(parts)?,
                by,
            },
            Self::Turn { parts, degrees } => Edit::Turn {
                objects: all(parts)?,
                degrees,
                around: None,
            },
            Self::Resize { parts, factors } => Edit::Scale {
                objects: all(parts)?,
                factors,
                around: None,
            },
            Self::Mirror { parts, axis } => Edit::Mirror {
                objects: all(parts)?,
                axis,
                around: None,
            },
            Self::DropToBed { parts } => Edit::DropToBed {
                objects: all(parts)?,
                together: false,
            },
            Self::Centre { parts } => Edit::Centre {
                objects: all(parts)?,
                at: [table.bed[0] / 2.0, table.bed[1] / 2.0],
            },
            Self::Arrange {} => Edit::Pack {
                plate: Some(plate),
                bed: [table.bed[0], table.bed[1]],
                gap: table.gap,
                margin: table.margin,
            },
            Self::Copy { parts, by } => Edit::Duplicate {
                objects: all(parts)?,
                by,
                plate: None,
            },
            Self::Delete { parts } => Edit::Delete {
                objects: all(parts)?,
            },
            Self::Group { parts } => Edit::Group {
                objects: all(parts)?,
            },
            Self::Ungroup { parts } => Edit::Ungroup {
                objects: all(parts)?,
            },
            Self::Create { shape, at, edges } => {
                // Round ones are measured from their middle.
                let [low, _] = shape.footprint();
                Edit::Create {
                    recipe: recipe(shape, edges),
                    name: None,
                    at: [at[0] - low[0], at[1] - low[1], at[2]],
                    plate,
                }
            }
            Self::Reshape { part, shape, edges } => {
                let id = one(part)?;
                let known = object(id).and_then(|known| known.recipe.clone());
                let known = known.ok_or("That part wasn't made from dimensions.")?;
                if known.base.name() != shape.name() {
                    return Err("A part can't become a different kind of part.".to_owned());
                }
                Edit::Reshape {
                    object: id,
                    recipe: Recipe {
                        base: shape,
                        edges: edges.or(known.edges),
                        holes: known.holes,
                    },
                }
            }
            Self::Cut {
                part,
                point,
                direction,
                keep,
            } => Edit::Cut {
                object: one(part)?,
                point,
                direction,
                keep,
            },
            Self::Split { part } => Edit::Split { object: one(part)? },
            Self::Combine { parts, how } => Edit::Combine {
                how,
                objects: all(parts)?,
                keep_tools: false,
            },
            Self::Drill {
                part,
                start,
                direction,
                diameter,
                depth,
            } => {
                let long = direction.iter().map(|part| part * part).sum::<f64>().sqrt();
                let back = |at: usize| start[at] - direction[at] / long * PAST;
                Edit::Drill {
                    object: one(part)?,
                    // Without a direction it's refused later, with better words.
                    start: if long > 0.0 {
                        [back(0), back(1), back(2)]
                    } else {
                        start
                    },
                    direction,
                    diameter,
                    depth: depth + 2.0 * PAST,
                }
            }
            Self::CutBox { part, corner, size } => {
                let id = one(part)?;
                let (mut low, mut high) = (corner, corner);
                for axis in 0..3 {
                    high[axis] += size[axis];
                    let Some(object) = object(id) else { continue };
                    // Where it ends with the part, it goes a little further.
                    if (low[axis] - object.bounds.min[axis]).abs() < PAST {
                        low[axis] = object.bounds.min[axis] - PAST;
                    }
                    if (high[axis] - object.bounds.max[axis]).abs() < PAST {
                        high[axis] = object.bounds.max[axis] + PAST;
                    }
                }
                Edit::CutBox {
                    object: id,
                    corner: low,
                    size: [0, 1, 2].map(|axis| high[axis] - low[axis]),
                }
            }
            Self::AddBase {
                part,
                thickness,
                margin,
            } => {
                let object = one(part)?;
                return Ok(vec![
                    Edit::AddBase {
                        object,
                        thickness,
                        margin,
                        sink: HOLD_BASE,
                    },
                    // The base would be below the bed.
                    Edit::DropToBed {
                        objects: vec![object],
                        together: false,
                    },
                ]);
            }
            Self::AddText {
                text,
                at,
                height,
                depth,
                part,
                sink,
            } => {
                let onto = part.map(one).transpose()?;
                let sink = sink && onto.is_some();
                let (below, above) = match (onto, sink) {
                    (None, _) => (0.0, depth),
                    (Some(_), true) => (depth, PAST),
                    (Some(_), false) => (HOLD, depth),
                };
                Edit::AddText {
                    text,
                    put: Blocks {
                        sink,
                        at: [at[0], at[1], at[2] - below],
                        size: height / LETTER,
                        depth: below + above,
                        name: None,
                        plate: onto.is_none().then_some(plate),
                        onto,
                    },
                }
            }
            Self::Repair { part } => Edit::Repair {
                object: one(part)?,
                fix_normals: true,
                fill_small_holes: true,
                smallest_piece: 1,
            },
            Self::Simplify { part, tolerance } => Edit::Simplify {
                object: one(part)?,
                tolerance,
            },
            Self::PrintWith { parts, filament } => Edit::Assign {
                objects: all(parts)?,
                filament: Some(filament),
            },
            Self::AddFilament { material, colour } => Edit::AddFilament {
                material,
                name: None,
                colour: from_hex(&colour).ok_or("It isn't clear which colour it means.")?,
            },
        };
        Ok(vec![edit])
    }
}

/// A part from dimensions in words, such as `a block (width 20, depth 20, height 5)`.
fn made(shape: &Base, edges: Option<&Edges>) -> String {
    let mut text = format!("a {}", shape.name().to_lowercase());
    let sizes = serde_json::to_value(shape).unwrap_or_default();
    let sizes = sizes.as_object().into_iter().flatten();
    let sizes: Vec<_> = sizes
        .filter_map(|(name, size)| Some(format!("{name} {}", short(size.as_f64()?))))
        .collect();
    let _ = write!(text, " ({})", sizes.join(", "));
    if let Some(edges) = edges {
        let _ = write!(text, " with edges of {} mm", short(edges.size));
    }
    text
}
