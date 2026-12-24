//! Reads the moves of a sliced plate, layer by layer. It understands exactly what the checked version
//! of Bambu Studio writes for this printer, and refuses anything else. It isn't a simulation of the
//! printer: heating, homing and what happens before the first and after the last layer are left out.

use crate::engine::ROOM;
use std::{
    collections::{BTreeSet, HashMap},
    f64::consts::{PI, TAU},
};

pub const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_LINES: usize = 12_000_000;
const MAX_LINE: usize = 32 * 1024;
const MAX_LAYERS: usize = 10_000;
const MAX_SEGMENTS: usize = 12_000_000;
/// Numbers in the file are rounded.
const ROUNDING: f64 = 0.005;
/// Arcs are shown as straight pieces that turn by this much at most.
const STEP: f64 = PI / 12.0;
/// Until the slicer says how wide its lines are.
const USUAL_WIDTH: f64 = 0.42;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Toolpath {
    /// What the moves are for. The first one is travelling.
    pub features: Vec<String>,
    /// Moves of one kind only differ in where they go.
    pub kinds: Vec<Kind>,
    pub layers: Vec<Layer>,
    /// The slicer's own numbers for the parts.
    pub objects: BTreeSet<u32>,
    /// Straight pieces, in all layers together.
    pub segments: usize,
    /// Moves that leave plastic. An arc is one.
    pub deposits: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layer {
    /// The top of the layer, in millimetres.
    pub z: f64,
    pub height: f64,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub from: [f32; 3],
    pub to: [f32; 3],
    /// A position in [`Toolpath::kinds`].
    pub kind: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kind {
    /// A position in [`Toolpath::features`].
    pub feature: u8,
    /// Which filament it prints with, counted from 1. `None` while travelling.
    pub filament: Option<u8>,
    pub object: Option<u32>,
    /// Of the printed line, in millimetres. Zero while travelling.
    pub width: f32,
    pub height: f32,
}

impl Toolpath {
    pub fn kind(&self, segment: &Segment) -> &Kind {
        &self.kinds[segment.kind as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadPath {
    /// It goes outside the space the printer has.
    Outside,
    /// There's more of it than can be shown.
    TooLong,
    /// Completes the sentence "The slicer's instructions can't be used: …".
    Unknown(&'static str),
}

type Result<T> = std::result::Result<T, BadPath>;

fn need(ok: bool, reason: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(BadPath::Unknown(reason))
    }
}

/// The parts of the file, in the order they have to come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Header,
    Start,
    Body,
    Finish,
    End,
}

fn next_section(comment: &str) -> Option<(Section, Section)> {
    Some(match comment {
        "EXECUTABLE_BLOCK_START" => (Section::Header, Section::Start),
        "MACHINE_START_GCODE_END" => (Section::Start, Section::Body),
        "MACHINE_END_GCODE_START" => (Section::Body, Section::Finish),
        "EXECUTABLE_BLOCK_END" => (Section::Finish, Section::End),
        _ => return None,
    })
}

/// Commands within the layers that move nothing, such as setting a temperature or a fan.
const NO_MOVES: [&str; 23] = [
    "M73", "M73.2", "M104", "M105", "M106", "M107", "M140", "M142", "M190", "M204", "M205", "M220",
    "M221", "M400", "M622", "M622.1", "M623", "M971", "M981", "M991", "M1002", "M1003", "M1004",
];

/// A plain decimal number, without an exponent.
fn number(text: &str, least: f64, most: f64) -> Option<f64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let plain = digits
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
        && digits.bytes().any(|byte| byte.is_ascii_digit());
    let number = text.parse::<f64>().ok().filter(|_| plain)?;
    (least..=most).contains(&number).then_some(number)
}

fn whole(text: &str, least: u32, most: u32) -> Option<u32> {
    let digits = (1..=9).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit());
    let number = text.parse().ok().filter(|_| digits)?;
    (least..=most).contains(&number).then_some(number)
}

/// The letters of a move with their numbers.
#[derive(Default)]
struct Words {
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    e: Option<f64>,
    f: Option<f64>,
    i: Option<f64>,
    j: Option<f64>,
    p: Option<f64>,
}

impl Words {
    fn read<'a>(words: impl Iterator<Item = &'a str>) -> Result<(Self, usize)> {
        const WRONG: &str = "a move has something in it that isn't known";
        let (mut found, mut count) = (Self::default(), 0);
        for word in words {
            let wrong = BadPath::Unknown(WRONG);
            let (letter, value) = word.split_at_checked(1).ok_or(wrong)?;
            let place = match letter {
                "X" => &mut found.x,
                "Y" => &mut found.y,
                "Z" => &mut found.z,
                "E" => &mut found.e,
                "F" => &mut found.f,
                "I" => &mut found.i,
                "J" => &mut found.j,
                "P" => &mut found.p,
                _ => return Err(wrong),
            };
            need(place.is_none(), WRONG)?;
            *place = Some(number(value, -1e8, 1e8).ok_or(wrong)?);
            count += 1;
        }
        Ok((found, count))
    }
}

fn inside(point: [f64; 3]) -> bool {
    let within = |(at, most): (f64, f64)| (-ROUNDING..=most + ROUNDING).contains(&at);
    point.into_iter().zip(ROOM).all(within)
}

/// The pieces of an arc after its first point.
fn arc(start: [f64; 3], end: [f64; 3], words: &Words, clockwise: bool) -> Result<Vec<[f64; 3]>> {
    let turns = words.p.unwrap_or(0.0);
    let moves = words.x.is_some() || words.y.is_some();
    need(
        (words.i.is_some() || words.j.is_some())
            && (turns == 0.0 || turns == 1.0)
            && (turns == 0.0 || !moves),
        "an arc isn't written the way it should be",
    )?;
    let (i, j) = (words.i.unwrap_or(0.0), words.j.unwrap_or(0.0));
    let middle = [start[0] + i, start[1] + j];
    let radius = i.hypot(j);
    let ends = (end[0] - middle[0]).hypot(end[1] - middle[1]);
    need(
        radius > 0.0 && radius <= 512.0 && (ends - radius).abs() <= 0.01,
        "an arc doesn't end on its circle",
    )?;
    let first = (-j).atan2(-i);
    let last = (end[1] - middle[1]).atan2(end[0] - middle[0]);
    let way = if clockwise { -1.0 } else { 1.0 };
    let whole = start[0] == end[0] && start[1] == end[1];
    let turn = if whole {
        TAU
    } else {
        let turn = ((last - first) * way).rem_euclid(TAU);
        if turn == 0.0 { TAU } else { turn }
    };
    let point = |angle: f64, share: f64| {
        [
            middle[0] + radius * angle.cos(),
            middle[1] + radius * angle.sin(),
            start[2] + (end[2] - start[2]) * share,
        ]
    };
    // The pieces cut corners, so the furthest points are checked on the arc itself.
    for quarter in 0..4 {
        let angle = f64::from(quarter) * PI / 2.0;
        let along = ((angle - first) * way).rem_euclid(TAU);
        if along <= turn && !inside(point(angle, along / turn)) {
            return Err(BadPath::Outside);
        }
    }
    let steps = (turn / STEP).ceil().max(1.0) as u32;
    let mut points: Vec<_> = (1..steps)
        .map(|step| f64::from(step) / f64::from(steps))
        .map(|share| point(first + way * turn * share, share))
        .collect();
    points.push(end);
    Ok(points)
}

/// The layer that's being read.
#[derive(Default)]
struct Open {
    z: Option<f64>,
    height: Option<f64>,
    deposits: usize,
}

struct Reader {
    found: Toolpath,
    layer: Option<Open>,
    section: Section,
    producer: bool,
    /// How many layers the header promises.
    promised: Option<usize>,
    /// The tool that's active, counted from 1.
    tool: Option<u8>,
    finished: bool,
    place: [Option<f64>; 3],
    relative: bool,
    relative_e: Option<bool>,
    e: f64,
    feature: Option<String>,
    object: Option<u32>,
    /// What the slicer said last about its lines.
    width: f64,
    height: f64,
    /// Where each kind is in [`Toolpath::kinds`].
    kinds: HashMap<(u8, Option<u32>, u32, u32), u32>,
}

/// `version` is the slicer's, such as `02.09.01.70`. `parts` is how many parts were given to it.
pub fn read(bytes: &[u8], version: &str, parts: usize) -> Result<Toolpath> {
    need(
        !bytes.is_empty() && bytes.len() <= MAX_BYTES,
        "they're empty or too long",
    )?;
    let mut reader = Reader {
        found: Toolpath {
            features: vec!["Travel".to_owned()],
            ..Toolpath::default()
        },
        layer: None,
        section: Section::Header,
        producer: false,
        promised: None,
        tool: None,
        finished: false,
        place: [None; 3],
        relative: false,
        relative_e: None,
        e: 0.0,
        feature: None,
        object: None,
        width: USUAL_WIDTH,
        height: 0.0,
        kinds: HashMap::new(),
    };
    for (count, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        need(
            count < MAX_LINES && line.len() < MAX_LINE && !line.contains(&0),
            "they're too long",
        )?;
        let line = str::from_utf8(line).map_err(|_| BadPath::Unknown("they aren't text"))?;
        reader.line(line, version)?;
    }
    let Reader {
        found,
        layer,
        section,
        producer,
        promised,
        finished,
        ..
    } = reader;
    let complete = producer && finished && section == Section::End;
    let last = layer.is_some_and(|layer| layer.deposits > 0);
    need(
        complete && last && promised == Some(found.layers.len()),
        "some of them are missing",
    )?;
    need(
        found.objects.len() == parts,
        "they don't print every part, or not as separate parts",
    )?;
    Ok(found)
}

impl Reader {
    fn line(&mut self, line: &str, version: &str) -> Result<()> {
        let (command, comment) = line.split_once(';').unwrap_or((line, ""));
        let (command, comment) = (command.trim(), comment.trim());
        if self.section == Section::Header {
            if let Some(producer) = comment.strip_prefix("BambuStudio ") {
                need(
                    !self.producer && producer == version,
                    "another slicer wrote them",
                )?;
                self.producer = true;
            }
            if let Some(count) = comment.strip_prefix("total layer number:") {
                let count = whole(count.trim(), 1, MAX_LAYERS as u32);
                let count = count.ok_or(BadPath::Unknown("they have too many layers"))?;
                let again = self.promised.replace(count as usize);
                need(again.is_none(), "they contradict themselves")?;
            }
        }
        if let Some((old, new)) = next_section(comment) {
            need(
                self.section == old && command.is_empty(),
                "their parts aren't in order",
            )?;
            self.section = new;
            return Ok(());
        }
        if let Some(tool) = command.strip_prefix('T') {
            return self.change_tool(tool);
        }
        if self.section != Section::Body {
            let quiet = matches!(self.section, Section::Start | Section::Finish);
            return need(command.is_empty() || quiet, "there's more after the end");
        }
        self.remark(comment)?;
        let mut words = command.split_ascii_whitespace();
        match words.next() {
            None => Ok(()),
            Some(name) => self.perform(name, words),
        }
    }

    fn change_tool(&mut self, tool: &str) -> Result<()> {
        // The checked profiles use one filament. The last command puts the tool away.
        let away = tool == "65535" && self.section == Section::Finish;
        let first = tool == "0"
            && matches!(
                self.section,
                Section::Start | Section::Body | Section::Finish
            );
        need(
            !self.finished && (away || first),
            "they use a filament that they shouldn't",
        )?;
        self.finished = away;
        self.tool = (!away).then_some(1);
        Ok(())
    }

    /// What the slicer says about the moves that follow.
    fn remark(&mut self, comment: &str) -> Result<()> {
        const LAYERS: &str = "their layers aren't in order";
        if comment == "CHANGE_LAYER" {
            let empty = self.layer.as_ref().is_some_and(|layer| layer.deposits == 0);
            need(!empty && self.found.layers.len() < MAX_LAYERS, LAYERS)?;
            self.found.layers.push(Layer::default());
            self.layer = Some(Open::default());
            (self.feature, self.object) = (None, None);
        } else if let Some(z) = comment.strip_prefix("Z_HEIGHT:") {
            let z = number(z.trim(), 0.001, ROOM[2] + ROUNDING);
            let [.., before, _] = &self.found.layers[..] else {
                return self.set_z(z, 0.0);
            };
            let before = before.z;
            self.set_z(z, before)?;
        } else if let Some(height) = comment.strip_prefix("LAYER_HEIGHT:") {
            let height = number(height.trim(), 0.001, 1.0).ok_or(BadPath::Unknown(LAYERS))?;
            let layer = self.layer.as_mut().filter(|layer| layer.z.is_some());
            let layer = layer.ok_or(BadPath::Unknown(LAYERS))?;
            self.height = height;
            if layer.height.is_none() {
                layer.height = Some(height);
                if let Some(layer) = self.found.layers.last_mut() {
                    layer.height = height;
                }
            } else {
                // Bridges, for one, say how thick their lines are.
                need(self.feature.is_some(), LAYERS)?;
            }
        } else if let Some(width) = comment.strip_prefix("LINE_WIDTH:") {
            let width = number(width.trim(), 0.01, 2.5);
            self.width = width.ok_or(BadPath::Unknown("a printed line has no proper width"))?;
        } else if let Some(feature) = comment.strip_prefix("FEATURE:") {
            let feature = feature.trim();
            let plain = !feature.is_empty()
                && feature.chars().count() <= 64
                && !feature.chars().any(char::is_control);
            need(plain, "a kind of move has no proper name")?;
            self.feature = Some(feature.to_owned());
        } else if let Some(object) = comment.strip_prefix("OBJECT_ID:") {
            let object = whole(object.trim(), 0, 999_999_999);
            let object = object.ok_or(BadPath::Unknown("a part has no proper number"))?;
            self.object = Some(object);
        }
        Ok(())
    }

    fn set_z(&mut self, z: Option<f64>, before: f64) -> Result<()> {
        let layer = self.layer.as_mut().filter(|layer| layer.z.is_none());
        let (Some(z), Some(layer)) = (z.filter(|z| *z > before), layer) else {
            return Err(BadPath::Unknown("their layers aren't in order"));
        };
        layer.z = Some(z);
        if let Some(layer) = self.found.layers.last_mut() {
            layer.z = z;
        }
        Ok(())
    }

    fn perform<'a>(&mut self, name: &str, mut words: impl Iterator<Item = &'a str>) -> Result<()> {
        const UNKNOWN: &str = "they have a command that isn't known";
        match name {
            // Which parts can still be skipped while printing.
            "M624" | "M639" => {
                let mask = |word: &str| {
                    let coded =
                        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/');
                    let (front, back) = word.split_at_checked(11).unwrap_or(("", ""));
                    front.bytes().all(coded) && back == "="
                };
                let good = words.next().is_some_and(mask) && words.next().is_none();
                return need(good, UNKNOWN);
            }
            "M625" => return need(words.next().is_none(), UNKNOWN),
            _ if NO_MOVES.contains(&name) => return Ok(()),
            "G17" | "G21" | "G90" | "G91" | "M82" | "M83" => {
                need(words.next().is_none(), UNKNOWN)?;
                match name {
                    "G90" | "G91" => self.relative = name == "G91",
                    "M82" | "M83" => self.relative_e = Some(name == "M83"),
                    _ => {}
                }
                return Ok(());
            }
            "G92" => {
                let (words, count) = Words::read(words)?;
                let e = words.e.filter(|_| count == 1);
                self.e = e.ok_or(BadPath::Unknown(UNKNOWN))?;
                return Ok(());
            }
            "G0" | "G1" | "G2" | "G3" => {}
            _ => return need(false, UNKNOWN),
        }
        let is_arc = matches!(name, "G2" | "G3");
        let (words, count) = Words::read(words)?;
        let bent = words.i.is_some() || words.j.is_some() || words.p.is_some();
        need(
            count > 0 && words.f.is_none_or(|speed| speed > 0.0) && (is_arc || !bent),
            "a move has something in it that isn't known",
        )?;
        self.travel(&words, is_arc, name == "G2")
    }

    /// Moves, and leaves plastic behind if the filament moves too.
    fn travel(&mut self, words: &Words, is_arc: bool, clockwise: bool) -> Result<()> {
        const LOST: &str = "it isn't clear where a move starts";
        let mut change = 0.0;
        if let Some(e) = words.e {
            let relative = self.relative_e.ok_or(BadPath::Unknown(LOST))?;
            change = if relative { e } else { e - self.e };
            self.e += change;
        }
        let mut end = self.place;
        for (axis, to) in [words.x, words.y, words.z].into_iter().enumerate() {
            if let Some(to) = to {
                let from = if self.relative {
                    self.place[axis].ok_or(BadPath::Unknown(LOST))?
                } else {
                    0.0
                };
                end[axis] = Some(to + from);
            }
            let within = |at: f64| (-ROUNDING..=ROOM[axis] + ROUNDING).contains(&at);
            if !end[axis].is_none_or(within) {
                return Err(BadPath::Outside);
            }
        }
        let start = self.place;
        self.place = end;
        let moves = is_arc || end != start;
        let deposits = change > 1e-7 && moves;
        let known = |place: [Option<f64>; 3]| {
            let [x, y, z] = place;
            Some([x?, y?, z?])
        };
        let ends = known(start).zip(known(end));
        need(!is_arc || ends.is_some(), LOST)?;
        let points = match ends {
            Some((from, to)) if is_arc => arc(from, to, words, clockwise)?,
            Some((_, to)) => vec![to],
            None => Vec::new(),
        };
        let layer = self.layer.as_mut().filter(|layer| layer.z.is_some());
        if deposits {
            const ODD: &str = "it isn't clear what a printed line is for";
            let printed = self.feature.as_deref();
            let printed = printed.is_some_and(|name| !matches!(name, "Custom" | "Travel"));
            let layer = layer.as_ref().filter(|layer| layer.height.is_some());
            let z = layer.and_then(|layer| layer.z);
            let level = z.zip(ends).is_some_and(|(z, (from, to))| {
                // It has to be at the height of its layer, and go somewhere.
                let across = is_arc || from[..2] != to[..2];
                (from[2] - z).abs() <= 0.02 && (to[2] - z).abs() <= 0.02 && across
            });
            need(level && printed && self.tool == Some(1), ODD)?;
            self.found.deposits += 1;
            self.found.objects.extend(self.object);
        }
        let (Some(layer), Some((from, _)), true) = (layer, ends, moves) else {
            return Ok(());
        };
        layer.deposits += usize::from(deposits);
        let name = self.feature.as_deref().filter(|_| deposits);
        let name = name.unwrap_or("Travel");
        let features = &mut self.found.features;
        let feature = match features.iter().position(|known| known == name) {
            Some(position) => position,
            None => {
                need(features.len() < 128, "they have too many kinds of moves")?;
                features.push(name.to_owned());
                features.len() - 1
            }
        };
        self.found.segments += points.len();
        if self.found.segments > MAX_SEGMENTS {
            return Err(BadPath::TooLong);
        }
        let printed = |size: f64| if deposits { size as f32 } else { 0.0 };
        let kind = self.kind(Kind {
            feature: feature as u8,
            filament: deposits.then_some(1),
            object: self.object,
            width: printed(self.width),
            height: printed(self.height),
        });
        let Some(layer) = self.found.layers.last_mut() else {
            return Ok(());
        };
        let mut from = from;
        for to in points {
            layer.segments.push(Segment {
                from: from.map(|part| part as f32),
                to: to.map(|part| part as f32),
                kind,
            });
            from = to;
        }
        Ok(())
    }

    fn kind(&mut self, kind: Kind) -> u32 {
        let key = (
            kind.feature,
            kind.object,
            kind.width.to_bits(),
            kind.height.to_bits(),
        );
        let kinds = &mut self.found.kinds;
        *self.kinds.entry(key).or_insert_with(|| {
            kinds.push(kind);
            kinds.len() as u32 - 1
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: &str = "02.09.01.70";

    /// The least that's a complete file. It's nothing to print with.
    fn smallest(arc: &str) -> String {
        format!(
            "; BambuStudio {VERSION}\n; total layer number: 1\n; EXECUTABLE_BLOCK_START\nT0\n\
             ; MACHINE_START_GCODE_END\nG90\nG21\nM83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n\
             ; LAYER_HEIGHT: 0.2\n; OBJECT_ID: 8\nG1 X10 Y10 Z.2 F6000\n; FEATURE: Outer wall\n\
             G1 X20 Y10 E.5 F1000\nG17\n{arc}\n; MACHINE_END_GCODE_START\nT65535\n\
             ; EXECUTABLE_BLOCK_END\n"
        )
    }

    const SPIRAL: &str = "G3 Z.6 I1 J0 P1 F6000";

    #[test]
    fn lines_and_spirals_are_found_where_they_are() {
        let found = read(smallest(SPIRAL).as_bytes(), VERSION, 1).unwrap();
        assert_eq!((found.deposits, found.segments), (1, 25));
        assert_eq!(found.features, ["Travel", "Outer wall"]);
        let layer = &found.layers[0];
        assert_eq!((layer.z, layer.height, found.layers.len()), (0.2, 0.2, 1));
        let first = &layer.segments[0];
        assert_eq!(
            (first.from, first.to),
            ([10.0, 10.0, 0.2], [20.0, 10.0, 0.2])
        );
        let printed = Kind {
            feature: 1,
            filament: Some(1),
            object: Some(8),
            width: 0.42,
            height: 0.2,
        };
        assert_eq!(found.kind(first), &printed);
        let last = &layer.segments[24];
        let travel = Kind {
            feature: 0,
            filament: None,
            width: 0.0,
            height: 0.0,
            ..printed
        };
        assert_eq!(found.kind(last), &travel);
        assert_eq!((last.to, found.kinds.len()), ([20.0, 10.0, 0.6], 2));
        // Halfway around, on the other side of the circle and halfway up.
        let half = layer.segments[12].to;
        assert!(
            (half[0] - 22.0).abs() < 1e-5 && (half[2] - 0.4).abs() < 1e-6,
            "{half:?}"
        );
    }

    #[test]
    fn anything_unexpected_is_refused() {
        let good = smallest(SPIRAL);
        assert!(read(good.as_bytes(), VERSION, 1).is_ok());
        let outside = [
            ("X20 Y10", "X260 Y10"),
            ("X10 Y10 Z.2", "X-1 Y10 Z.2"),
            // The arc reaches out of the bed, although both its ends are on it.
            ("I1 J0", "I-20 J0"),
        ];
        for (old, new) in outside {
            let changed = good.replace(old, new);
            let bad = read(changed.as_bytes(), VERSION, 1);
            assert_eq!(bad, Err(BadPath::Outside), "{new}");
        }
        let unknown = [
            ("T0", "T2"),
            ("G1 X20 Y10 E.5", "G1 X20 Y10 E-.5"),
            ("; EXECUTABLE_BLOCK_END", ""),
            ("G17", "G53"),
            ("G17", "M600"),
            ("G17", "G4 S5"),
            ("; BambuStudio 02.09.01.70", "; OrcaSlicer 2.5.2"),
            ("; BambuStudio 02.09.01.70", "; BambuStudio 02.09.02.00"),
            ("total layer number: 1", "total layer number: 2"),
            ("; Z_HEIGHT: 0.2", ""),
            ("; LAYER_HEIGHT: 0.2", ""),
            (
                "; LAYER_HEIGHT: 0.2",
                "; LAYER_HEIGHT: 0.2\n; LINE_WIDTH: wide",
            ),
            ("; FEATURE: Outer wall", ""),
            ("; FEATURE: Outer wall", "; FEATURE: Custom"),
            ("T65535", ""),
            ("T65535", "T65535\nT0"),
            ("M83", ""),
            ("E.5", "E5e-1"),
            ("E.5", "E.5 E.5"),
            ("E.5", "E.5 S1"),
            ("E.5 F1000", "E.5 F0"),
            ("; MACHINE_START_GCODE_END", ""),
            // The end isn't on the circle.
            (SPIRAL, "G3 X25 Y10 I1 J0"),
            // A line that's printed above its layer.
            ("G1 X20 Y10 E.5", "G1 X20 Y10 Z.5 E.5"),
        ];
        for (old, new) in unknown {
            let changed = good.replacen(old, new, 1);
            assert_ne!(changed, good);
            let bad = read(changed.as_bytes(), VERSION, 1);
            assert!(matches!(bad, Err(BadPath::Unknown(_))), "{new}: {bad:?}");
        }
        assert!(
            read(good.as_bytes(), VERSION, 2).is_err(),
            "a part is missing"
        );
        for bytes in [&b""[..], b"\0", b"\xff\xfe", &good.as_bytes()[..200]] {
            assert!(read(bytes, VERSION, 1).is_err());
        }
    }

    #[test]
    fn layers_have_to_go_up_and_print_something() {
        let two = |second: &str, moves: &str| {
            let more =
                format!("; CHANGE_LAYER\n; Z_HEIGHT: {second}\n; LAYER_HEIGHT: 0.2\n{moves}");
            smallest(&more).replace("number: 1", "number: 2")
        };
        let line = "G1 Z.4\n; FEATURE: Bridge\n; LINE_WIDTH: 0.399323\n; LAYER_HEIGHT: 0.4\n\
                    G1 X30 E.2\n; FEATURE: Outer wall\n; LAYER_HEIGHT: 0.2\nG1 X40 E.2";
        let good = read(two("0.4", line).as_bytes(), VERSION, 1).unwrap();
        assert_eq!(good.layers.len(), 2);
        // The thickness of a bridge's lines isn't the layer's.
        assert_eq!((good.layers[1].z, good.layers[1].height), (0.4, 0.2));
        assert_eq!(good.features, ["Travel", "Outer wall", "Bridge"]);
        let lines = good.layers[1].segments.iter().map(|line| {
            let kind = good.kind(line);
            (kind.feature, kind.width, kind.height)
        });
        // The width goes on until there's another one.
        assert_eq!(
            lines.collect::<Vec<_>>(),
            [(0, 0.0, 0.0), (2, 0.399323, 0.4), (1, 0.399323, 0.2)]
        );
        for (second, moves) in [("0.2", line), ("0.1", line), ("0.4", ""), ("0.4", "G1 Z.4")] {
            assert!(read(two(second, moves).as_bytes(), VERSION, 1).is_err());
        }
    }
}
