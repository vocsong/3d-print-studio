//! Text and pictures made of blocks, on a part or by themselves.

use super::{Context, Form, cuts::on_top, part::free_place, part::tidy};
use crate::{
    project::boxes::{FAR, choice, length, numbers},
    text::count,
    theme,
    view::{Hit, Mark},
};
use eframe::egui::{Color32, Rect, Sense, Slider, Ui, vec2};
use std::{fs::File, io::Read as _, path::Path};
use studio_edit::{Blocks, Edit, MAX_BLOCKS, MAX_LETTERS, MAX_PICTURE_BYTES, MAX_ROWS, Shades};
use studio_scene::Object;

/// How far raised blocks reach into the part, so they hold on to it.
const HOLD: f64 = 0.1;
const PAST: f64 = 0.01;

/// Where the blocks go, and how large they are.
struct Put {
    onto: Option<u32>,
    sink: bool,
    /// The middle of them all, on the surface.
    middle: [f64; 3],
    thickness: f64,
}

impl Put {
    fn new(onto: Option<&Object<i64>>) -> Self {
        Self {
            onto: onto.map(|object| object.id),
            sink: false,
            middle: onto.map_or([0.0; 3], |object| on_top(&object.bounds).map(tidy)),
            thickness: if onto.is_some() { 0.6 } else { 2.0 },
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        if self.onto.is_none() {
            length(ui, "Thickness", &mut self.thickness);
            return;
        }
        let ways = [(false, "Raised"), (true, "Cut in")];
        choice(ui, "Make it", &mut self.sink, ways);
        let name = if self.sink {
            "Goes in by"
        } else {
            "Sticks out by"
        };
        length(ui, name, &mut self.thickness);
        numbers(ui, "Middle", "mm", FAR, 0.1, &mut self.middle);
    }

    /// The front left corner of blocks that cover this much.
    fn corner(&self, context: &Context<'_>, size: [f64; 2]) -> [f64; 3] {
        if self.onto.is_none() {
            let [x, y] = free_place(context, size);
            return [x, y, 0.0];
        }
        let [x, y, z] = self.middle;
        [x - size[0] / 2.0, y - size[1] / 2.0, z]
    }

    fn blocks(&self, context: &Context<'_>, size: f64, counts: [usize; 2], name: &str) -> Blocks {
        let [x, y, surface] = self.corner(context, counts.map(|count| count as f64 * size));
        let (low, high) = match (self.onto, self.sink) {
            (None, _) => (0.0, self.thickness),
            (Some(_), true) => (surface - self.thickness, surface + PAST),
            (Some(_), false) => (surface - HOLD, surface + self.thickness),
        };
        let new = self.onto.is_none();
        Blocks {
            onto: self.onto,
            sink: self.sink,
            at: [x, y, low],
            size,
            depth: high - low,
            name: new.then(|| name.to_owned()),
            plate: new.then(|| context.plate.to_owned()),
        }
    }

    fn marks(&self, context: &Context<'_>, size: [f64; 2]) -> Vec<Mark> {
        // A new object can be seen by itself.
        let onto = self.onto.map(|_| self.corner(context, size));
        let mark = onto.map(|corner| Mark::rectangle(corner, size));
        mark.into_iter().collect()
    }
}

pub struct Text {
    text: String,
    height: f64,
    put: Put,
}

/// Letters are five blocks wide and seven high, with one between them.
const LETTER_ROWS: usize = 7;

impl Text {
    /// Puts it on this object, or makes a new one.
    pub fn new(onto: Option<&Object<i64>>) -> Self {
        Self {
            text: String::new(),
            height: 10.0,
            put: Put::new(onto),
        }
    }

    fn counts(&self) -> [usize; 2] {
        let letters = self.text.trim().chars().count();
        [(letters * 6).saturating_sub(1), LETTER_ROWS]
    }

    fn size(&self) -> f64 {
        self.height / LETTER_ROWS as f64
    }
}

impl Form for Text {
    fn title(&self) -> &str {
        "Text"
    }

    fn objects(&self) -> &[u32] {
        self.put.onto.as_slice()
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        theme::field(ui, "Text", &mut self.text, MAX_LETTERS);
        ui.small("Capital letters, numbers, spaces, and . _ - +");
        length(ui, "Letter height", &mut self.height);
        self.put.show(ui);
    }

    fn edit(&self, context: &Context<'_>) -> Result<Edit, String> {
        let text = self.text.trim();
        if text.is_empty() {
            return Err("Type the text first.".to_owned());
        }
        Ok(Edit::AddText {
            text: text.to_owned(),
            put: self.put.blocks(context, self.size(), self.counts(), text),
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        let hint = "Click the part where the middle of the text should go.";
        self.put.onto.map(|_| hint)
    }

    fn click(&mut self, hit: &Hit, _: &Context<'_>) {
        self.put.middle = hit.point.map(tidy);
    }

    fn marks(&self, context: &Context<'_>) -> Vec<Mark> {
        let counts = self.counts();
        if counts[0] == 0 {
            return Vec::new();
        }
        let size = counts.map(|count| count as f64 * self.size());
        self.put.marks(context, size)
    }
}

pub struct Picture {
    name: String,
    shades: Shades,
    detail: usize,
    darkness: u8,
    inverted: bool,
    /// What it's made of. Blocks can be changed one by one.
    rows: Vec<Vec<bool>>,
    width: f64,
    put: Put,
}

/// Reads the picture that was chosen.
pub fn open_picture(path: &Path, onto: Option<&Object<i64>>) -> Result<Box<dyn Form>, String> {
    let mut bytes = Vec::new();
    let limit = MAX_PICTURE_BYTES as u64 + 1;
    let read = File::open(path).and_then(|file| file.take(limit).read_to_end(&mut bytes));
    read.map_err(|error| format!("Studio couldn't open the picture: {error}"))?;
    let shades = Shades::read(&bytes).map_err(|error| error.to_string())?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut picture = Picture {
        name: name.into_owned(),
        shades,
        detail: 32,
        darkness: 128,
        inverted: false,
        rows: Vec::new(),
        width: 30.0,
        put: Put::new(onto),
    };
    picture.again();
    Ok(Box::new(picture))
}

impl Picture {
    fn again(&mut self) {
        let (detail, darkness) = (self.detail, self.darkness);
        self.rows = self.shades.rows(detail, darkness, self.inverted);
    }

    fn counts(&self) -> [usize; 2] {
        [self.rows[0].len(), self.rows.len()]
    }

    fn used(&self) -> usize {
        self.rows.iter().flatten().filter(|block| **block).count()
    }

    fn size(&self) -> f64 {
        self.width / self.counts()[0] as f64
    }

    /// Draws the blocks. Clicking one turns it on or off.
    fn show_blocks(&mut self, ui: &mut Ui) {
        let [columns, rows] = self.counts();
        let side = (ui.available_width() / columns as f32).min(200.0 / rows as f32);
        let size = vec2(side * columns as f32, side * rows as f32);
        let (place, response) = ui.allocate_exact_size(size, Sense::click());
        let response = response.on_hover_text("Click a block to turn it on or off.");
        response.widget_info(|| {
            let role = eframe::egui::Role::Image;
            eframe::egui::WidgetInfo::labeled(role, true, "Blocks of the picture")
        });
        if response.clicked()
            && let Some(at) = response.interact_pointer_pos()
        {
            let at = (at - place.min) / side;
            let row = self.rows.get_mut(at.y as usize);
            if let Some(block) = row.and_then(|row| row.get_mut(at.x as usize)) {
                *block = !*block;
            }
        }
        let painter = ui.painter_at(place);
        painter.rect_filled(place, 0.0, Color32::from_gray(20));
        for (y, row) in self.rows.iter().enumerate() {
            for (x, _) in row.iter().enumerate().filter(|(_, block)| **block) {
                let corner = place.min + vec2(x as f32, y as f32) * side;
                let block = Rect::from_min_size(corner, vec2(side, side));
                painter.rect_filled(block.shrink(side * 0.04), 0.0, theme::ACCENT);
            }
        }
    }
}

impl Form for Picture {
    fn title(&self) -> &str {
        "Picture"
    }

    fn objects(&self) -> &[u32] {
        self.put.onto.as_slice()
    }

    fn show(&mut self, ui: &mut Ui, _: &Context<'_>) {
        self.show_blocks(ui);
        let mut changed = false;
        ui.spacing_mut().slider_width = 110.0;
        let detail = Slider::new(&mut self.detail, 4..=MAX_ROWS).text("Detail");
        changed |= ui.add(detail).changed();
        let darkness = Slider::new(&mut self.darkness, 1..=255).text("Darkness");
        changed |= ui.add(darkness).changed();
        changed |= ui
            .checkbox(&mut self.inverted, "Swap light and dark")
            .changed();
        if changed {
            self.again();
        }
        length(ui, "Width of the picture", &mut self.width);
        self.put.show(ui);
    }

    fn edit(&self, context: &Context<'_>) -> Result<Edit, String> {
        match self.used() {
            0 => return Err("There are no blocks. Change the darkness.".to_owned()),
            used if used > MAX_BLOCKS => {
                let (used, most) = (count(used), count(MAX_BLOCKS));
                return Err(format!("{used} blocks is too many. Up to {most} work."));
            }
            _ => {}
        }
        let row = |row: &Vec<bool>| row.iter().map(|on| if *on { '1' } else { '0' }).collect();
        let put = self
            .put
            .blocks(context, self.size(), self.counts(), &self.name);
        Ok(Edit::AddPicture {
            rows: self.rows.iter().map(row).collect(),
            put,
        })
    }

    fn click_hint(&self) -> Option<&'static str> {
        let hint = "Click the part where the middle of the picture should go.";
        self.put.onto.map(|_| hint)
    }

    fn click(&mut self, hit: &Hit, _: &Context<'_>) {
        self.put.middle = hit.point.map(tidy);
    }

    fn marks(&self, context: &Context<'_>) -> Vec<Mark> {
        let size = self.counts().map(|count| count as f64 * self.size());
        self.put.marks(context, size)
    }
}
