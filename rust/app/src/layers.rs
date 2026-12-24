//! A sliced plate, layer by layer, the way it's going to be printed.

mod costs;

use crate::{
    ChooseFile, Go,
    engine::{Engine, Working},
    exports::Exports,
    text::{ago, count, duration, length, plain},
    theme::{self, named_button},
    view::{Drag, Look, Mark, Moves, View},
};
use costs::Costs;
use eframe::{
    egui::{
        Align, Checkbox, Color32, ComboBox, Key, Layout, RichText, ScrollArea, Sense, Slider,
        TextStyle, Ui, WidgetInfo, vec2,
    },
    egui_wgpu::RenderState,
};
use std::sync::Arc;
use studio_core::{AssetId, Error, JobId, Store};
use studio_slicer::{Air, Opened, Slice, read_slice, readable, slice_request, slice_result};

const SIDE: f32 = 304.0;
/// More would only hide the plate.
const MOST_MARKS: usize = 2000;

pub struct LayersPage {
    job: JobId,
    /// `None` if this computer can't draw in 3D.
    view: Option<View>,
    state: State,
}

enum State {
    Asked,
    Reading(Working<Read>),
    Failed(String),
    Ready(Box<Plate>),
}

/// A slice from the library.
struct Read {
    name: String,
    made: String,
    slice: Slice<i64>,
    opened: Opened,
    moves: Moves,
}

struct Plate {
    read: Arc<Read>,
    look: Look,
    /// Which layers have what, for each of the kinds of lines.
    places: Vec<Vec<[usize; 2]>>,
    /// Kinds that the user hid.
    hidden: Vec<bool>,
    air: InTheAir,
    costs: Costs,
    remarks: bool,
}

/// Lines that have nothing below them.
enum InTheAir {
    Unknown,
    Looking(Working<Air>),
    Known(Air),
    Failed(String),
}

fn read(store: &Store, job: JobId) -> Result<Read, Error> {
    let job = store.job(job)?;
    let slice = slice_result(&job)?;
    let opened = read_slice(store, AssetId(slice.file))?;
    Ok(Read {
        name: slice_request(&job)?.name,
        made: job.updated_at,
        moves: Moves::new(&opened.path),
        slice,
        opened,
    })
}

/// People know these from other slicers.
fn colour(feature: &str, position: usize) -> [u8; 3] {
    const OTHERS: [[u8; 3]; 5] = [
        [0x8E, 0xB8, 0xE5],
        [0xC9, 0xA2, 0xE0],
        [0x9C, 0xC9, 0x8B],
        [0xE0, 0xA9, 0x9C],
        [0xB9, 0xC4, 0xC2],
    ];
    match feature {
        "Travel" => [0x6E, 0x8F, 0xA8],
        "Outer wall" => [0xF0, 0x7F, 0x3E],
        "Inner wall" => [0xF2, 0xD1, 0x4E],
        "Overhang wall" => [0x4C, 0x6F, 0xF0],
        "Sparse infill" => [0xB8, 0x44, 0x3A],
        "Internal solid infill" => [0x9A, 0x62, 0xD0],
        "Floating vertical shell" => [0x70, 0x48, 0x9E],
        "Top surface" => [0xE8, 0x5D, 0x75],
        "Bottom surface" => [0xC5, 0xA7, 0xF0],
        "Bridge" | "Internal Bridge" => [0x3F, 0xB8, 0xC9],
        "Ironing" => [0xF5, 0xA0, 0x8A],
        "Gap infill" => [0xF2, 0xF2, 0xF2],
        "Skirt" | "Brim" => [0x2E, 0xA0, 0x8C],
        "Support" => [0x5B, 0xC8, 0x5B],
        "Support interface" | "Support transition" => [0x2C, 0x8A, 0x3E],
        "Prime tower" => [0xA9, 0xD8, 0xA0],
        _ => OTHERS[position % OTHERS.len()],
    }
}

/// The first layer of the next row of them, starting over after the last.
fn next(places: &[[usize; 2]], layer: usize) -> Option<usize> {
    let after = places.iter().find(|[first, _]| *first > layer);
    after.or(places.first()).map(|[first, _]| *first)
}

/// Such as "1 layer" or "2,000 lines".
fn several(number: usize, what: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{} {what}{plural}", count(number))
}

impl LayersPage {
    pub fn new(job: JobId, graphics: Option<RenderState>) -> Self {
        Self {
            job,
            view: graphics.map(View::new),
            state: State::Asked,
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        exports: &mut Exports,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        self.receive(engine);
        let mut go = None;
        let mut save = false;
        let job = self.job;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                go = Some(Go::Back);
            }
            if let State::Ready(plate) = &self.state {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::main_button(ui, "Print it").clicked() {
                        go = Some(Go::Print(job, None));
                    }
                    save = ui.button("Save the sliced file").clicked();
                    let read = &plate.read;
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.heading(&read.name);
                        ui.weak(format!("Sliced {}", ago(&read.made)));
                    });
                });
            }
        });
        match &mut self.state {
            State::Asked | State::Reading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading the layers…");
                });
            }
            State::Failed(problem) => {
                ui.colored_label(theme::ERROR, &*problem);
                ui.label("Slice the plate again to look at its layers.");
            }
            State::Ready(plate) => {
                if save {
                    let (file, name) = (AssetId(plate.read.slice.file), &plate.read.name);
                    exports.choose_sliced(engine, choose_file, file, name);
                }
                plate.show(ui, engine, self.view.as_mut());
            }
        }
        go
    }

    fn receive(&mut self, engine: &Engine) {
        match &self.state {
            State::Asked => {
                let job = self.job;
                let work = engine.work(false, move |store, _| read(store, job));
                self.state = State::Reading(work);
            }
            State::Reading(work) => match work.answer() {
                None => {}
                Some(Err(problem)) => self.state = State::Failed(problem),
                Some(Ok(read)) => {
                    let plate = Plate::new(read, engine);
                    if let Some(view) = &mut self.view {
                        view.show_moves(&plate.read.moves, plate.look.clone());
                    }
                    self.state = State::Ready(Box::new(plate));
                }
            },
            State::Failed(_) | State::Ready(_) => {}
        }
    }
}

impl Plate {
    fn new(read: Read, engine: &Engine) -> Self {
        let path = &read.opened.path;
        let features = path.features.iter();
        // Travelling is only in the way, unless somebody wants to see it.
        let hidden = (0..path.features.len()).map(|kind| kind == 0).collect();
        Self {
            look: Look {
                layer: path.layers.len() - 1,
                alone: false,
                part: None,
                colours: Vec::new(),
            },
            places: features.map(|name| path.layers_with(name)).collect(),
            hidden,
            air: InTheAir::Unknown,
            costs: Costs::load(&engine.store),
            remarks: false,
            read: Arc::new(read),
        }
        .coloured()
    }

    fn coloured(mut self) -> Self {
        self.colour();
        self
    }

    fn colour(&mut self) {
        let features = self.read.opened.path.features.iter().enumerate();
        let colours = features.zip(&self.hidden);
        self.look.colours = colours
            .map(|((position, name), hidden)| (!hidden).then(|| colour(name, position)))
            .collect();
    }

    fn show(&mut self, ui: &mut Ui, engine: &Engine, view: Option<&mut View>) {
        self.keys(ui);
        let height = ui.available_height();
        let gap = ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            let middle = (ui.available_width() - SIDE - gap).max(200.0);
            let downward = Layout::top_down(Align::Min);
            ui.allocate_ui_with_layout(vec2(middle, height), downward, |ui| {
                self.show_view(ui, view);
            });
            ui.allocate_ui_with_layout(vec2(SIDE, height), downward, |ui| {
                let side = ScrollArea::vertical().auto_shrink(false);
                side.show(ui, |ui| {
                    self.show_summary(ui);
                    self.show_kinds(ui);
                    self.show_air(ui, engine);
                    let summary = &self.read.slice.summary;
                    let material = &self.read.slice.profile.material;
                    let (seconds, grams) = (summary.seconds, summary.grams);
                    self.costs.show(ui, engine, material, grams, seconds);
                    self.show_remarks(ui);
                });
            });
        });
    }

    fn last(&self) -> usize {
        self.read.opened.path.layers.len() - 1
    }

    fn keys(&mut self, ui: &Ui) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let last = self.last();
        let layer = &mut self.look.layer;
        ui.input(|input| {
            let count = |key| input.num_presses(key);
            let up = count(Key::ArrowUp) + 10 * count(Key::PageUp);
            let down = count(Key::ArrowDown) + 10 * count(Key::PageDown);
            *layer = (*layer + up).min(last).saturating_sub(down);
            if input.key_pressed(Key::Home) {
                *layer = 0;
            }
            if input.key_pressed(Key::End) {
                *layer = last;
            }
        });
    }

    fn show_view(&mut self, ui: &mut Ui, view: Option<&mut View>) {
        let Some(view) = view else {
            theme::panel().show(ui, |ui| {
                ui.label("This computer can't show the layers in 3D.");
            });
            return;
        };
        let last = self.last();
        ui.horizontal(|ui| {
            view.show_tools(ui);
            ui.separator();
            ui.add(Checkbox::new(&mut self.look.alone, "Only this layer"));
        });
        let hint = ui.text_style_height(&TextStyle::Small) + 10.0;
        let title = ui.text_style_height(&TextStyle::Body) + ui.spacing().item_spacing.y;
        let across = ui.spacing().item_spacing.x + 24.0;
        let size = vec2(
            ui.available_width() - across,
            ui.available_height() - hint - title,
        );
        let marks = self.marks();
        view.show_moves(&self.read.moves, self.look.clone());
        ui.horizontal_top(|ui| {
            view.show(ui, size, &[], Drag::Turn, &marks);
            ui.spacing_mut().slider_width = size.y;
            let mut number = self.look.layer + 1;
            let slider = Slider::new(&mut number, 1..=last + 1)
                .vertical()
                .smart_aim(false)
                .show_value(false);
            let slider = ui.add(slider);
            slider.widget_info(|| WidgetInfo::slider(true, number as f64, "Layer"));
            self.look.layer = number - 1;
        });
        let layer = &self.read.opened.path.layers[self.look.layer];
        ui.horizontal(|ui| {
            let number = self.look.layer + 1;
            ui.strong(format!("Layer {} of {}", count(number), count(last + 1)));
            ui.label(format!(
                "{} high, {} thick",
                length(layer.z, 2),
                length(layer.height, 2)
            ));
            if self.nothing_shown() {
                ui.colored_label(theme::WARNING, "Everything on this layer is hidden.");
            }
        });
        let hint = "Arrow keys go up and down. Drag to turn. Hold Shift to slide. Scroll to zoom.";
        ui.small(RichText::new(hint).weak());
    }

    /// Whether the user chose to see nothing that's on this layer.
    fn nothing_shown(&self) -> bool {
        let path = &self.read.opened.path;
        let part = self.look.part;
        let part = part.and_then(|part| path.objects.iter().nth(part));
        let layer = &path.layers[self.look.layer];
        !layer.segments.iter().any(|segment| {
            let kind = path.kind(segment);
            let right = part.is_none() || kind.filament.is_some() && kind.object == part.copied();
            right && !self.hidden[usize::from(kind.feature)]
        })
    }

    fn marks(&self) -> Vec<Mark> {
        let InTheAir::Known(air) = &self.air else {
            return Vec::new();
        };
        let layer = &self.read.opened.path.layers[self.look.layer];
        let lines = air.layers.get(&self.look.layer).into_iter().flatten();
        let lines = lines.take(MOST_MARKS).map(|line| {
            let line = &layer.segments[*line];
            Mark::line(line.from.map(f64::from), line.to.map(f64::from))
        });
        lines.collect()
    }

    fn show_summary(&self, ui: &mut Ui) {
        let slice = &self.read.slice;
        let summary = &slice.summary;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(duration(summary.seconds)).heading());
            let (grams, metres) = (summary.grams, summary.metres);
            let material = &slice.profile.material;
            ui.label(format!("{grams:.1} g of {material}, {metres:.1} m"));
            let version = readable(&slice.version);
            ui.weak(format!(
                "{} mm layers, estimated by Bambu Studio {version}.",
                plain(slice.profile.layer)
            ));
        });
    }

    /// What the lines are for, with their colours, and which part to show.
    fn show_kinds(&mut self, ui: &mut Ui) {
        let read = self.read.clone();
        let path = &read.opened.path;
        let all = path.layers.len();
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Lines");
            ui.spacing_mut().item_spacing.y = 2.0;
            for (kind, name) in path.features.iter().enumerate() {
                let places = &self.places[kind];
                ui.horizontal(|ui| {
                    let (place, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                    let [r, g, b] = colour(name, kind);
                    ui.painter()
                        .rect_filled(place, 3.0, Color32::from_rgb(r, g, b));
                    let mut shown = !self.hidden[kind];
                    ui.add(Checkbox::new(&mut shown, name));
                    self.hidden[kind] = !shown;
                    let layers: usize = places.iter().map(|[from, to]| to - from + 1).sum();
                    // On every layer there's no next place to go to.
                    if layers == 0 || layers == all {
                        return;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().button_padding.x = 7.0;
                        let next = next(places, self.look.layer);
                        if named_button(ui, "Next", &format!("Next layer with {name}"))
                            && let Some(next) = next
                        {
                            self.look.layer = next;
                        }
                        ui.small(RichText::new(several(layers, "layer")).weak());
                    });
                });
            }
            self.colour();
            if path.objects.len() > 1 {
                ui.add_space(8.0);
                self.show_parts(ui);
            }
        });
    }

    fn show_parts(&mut self, ui: &mut Ui) {
        let names: Vec<_> = self.read.opened.parts.values().collect();
        let chosen = self.look.part.and_then(|part| names.get(part));
        let chosen = chosen.map_or("All parts", |name| name);
        let part = &mut self.look.part;
        ui.horizontal(|ui| {
            ui.label("Part");
            let list = ComboBox::from_id_salt("part of the slice").width(180.0);
            let list = list.selected_text(chosen).truncate();
            let list = list.show_ui(ui, |ui| {
                ui.selectable_value(part, None, "All parts");
                for (position, name) in names.iter().enumerate() {
                    ui.selectable_value(part, Some(position), &name[..]);
                }
            });
            let list = list.response;
            list.widget_info(|| WidgetInfo::labeled(eframe::egui::Role::ComboBox, true, "Part"));
        });
    }

    fn show_air(&mut self, ui: &mut Ui, engine: &Engine) {
        if let InTheAir::Looking(work) = &self.air
            && let Some(answer) = work.answer()
        {
            self.air = answer.map_or_else(InTheAir::Failed, InTheAir::Known);
        }
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong("Lines in the air");
            match &self.air {
                InTheAir::Unknown => {
                    ui.weak("Finds lines that are more than 1 mm from everything below them.");
                    if ui.button("Look for them").clicked() {
                        let read = self.read.clone();
                        let work =
                            engine.work(false, move |_, check| read.opened.path.in_the_air(check));
                        self.air = InTheAir::Looking(work);
                    }
                }
                InTheAir::Looking(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking…");
                    });
                }
                InTheAir::Failed(problem) => drop(ui.colored_label(theme::ERROR, problem)),
                InTheAir::Known(air) => {
                    let layer = &mut self.look.layer;
                    show_found(ui, air, layer);
                }
            }
        });
    }

    fn show_remarks(&mut self, ui: &mut Ui) {
        let notes = &self.read.slice.notes;
        if notes.is_empty() {
            return;
        }
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = if self.remarks {
                "Hide what the slicer said"
            } else {
                "What the slicer said"
            };
            if ui.button(text).clicked() {
                self.remarks = !self.remarks;
            }
            if self.remarks {
                for note in notes {
                    ui.label(remark(note));
                }
                ui.weak("It always says these. None of them is about this plate.");
            }
        });
    }
}

fn show_found(ui: &mut Ui, air: &Air, layer: &mut usize) {
    let lines: usize = air.layers.values().map(Vec::len).sum();
    if lines == 0 {
        ui.label("There are none.");
    } else {
        ui.horizontal_wrapped(|ui| {
            let layers = air.layers.len();
            ui.label(format!(
                "{} on {}",
                several(lines, "line"),
                several(layers, "layer")
            ));
            let places: Vec<_> = air.layers.keys().map(|layer| [*layer; 2]).collect();
            if named_button(ui, "Next", "Next layer with lines in the air")
                && let Some(next) = next(&places, *layer)
            {
                *layer = next;
            }
        });
        if let Some(here) = air.layers.get(layer) {
            ui.label(format!(
                "{} on this layer, marked.",
                several(here.len(), "line")
            ));
        }
        ui.weak("This goes by the middle of each line. It doesn't tell how well they print.");
    }
    if !air.unclear.is_empty() {
        let layers = several(air.unclear.len(), "layer");
        ui.weak(format!("{layers} couldn't be compared with the one below."));
    }
}

/// The slicer's usual remarks, in words.
fn remark(note: &str) -> &str {
    match note {
        "default_colour" => "The parts came without a colour, so it used its own.",
        "unused_support_kind" => "If supports were on, they would look like trees.",
        "tool_put_away" => "At the very end it puts the filament away with a number of its own.",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_goes_around() {
        let places = [[2, 4], [7, 7], [9, 12]];
        for (from, to) in [(0, 2), (2, 7), (3, 7), (7, 9), (9, 2), (12, 2)] {
            assert_eq!(next(&places, from), Some(to), "{from}");
        }
        assert_eq!(next(&[], 3), None);
    }

    #[test]
    fn different_lines_have_different_colours() {
        let usual = [
            "Travel",
            "Outer wall",
            "Inner wall",
            "Overhang wall",
            "Sparse infill",
            "Internal solid infill",
            "Top surface",
            "Bottom surface",
            "Bridge",
        ];
        for (position, name) in usual.iter().enumerate() {
            for other in &usual[..position] {
                let far = colour(name, 0)
                    .iter()
                    .zip(colour(other, 0))
                    .map(|(a, b)| u32::from(a.abs_diff(b)))
                    .sum::<u32>();
                assert!(far > 60, "{name} looks like {other}");
            }
        }
    }
}
