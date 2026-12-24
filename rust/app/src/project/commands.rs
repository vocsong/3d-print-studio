//! What can be done with the open project. Buttons, keys and the search all lead here.

use super::{
    Act, BED, Card, Checks, Dialog, Files, GAP, Loaded, MARGIN, Measure, ProjectPage, Slicing,
    Start, filaments, find_plate, form, plate_name, tool,
};
use crate::{
    commands::{self, Command, NONE, pressed},
    engine::Engine,
    view::LookFrom,
};
use eframe::egui::{Key, Modifiers, Ui};
use std::collections::BTreeSet;
use studio_edit::Edit;
use studio_inspect::Settings;
use studio_scene::Scene;

pub enum Do {
    Act(Act),
    Start(Start),
    Files(Files),
    Show(Dialog),
    ChangeFilaments,
    Check,
    Measure,
    Slice,
    LookFrom(LookFrom),
    PickAll,
    Plate(String),
}

impl ProjectPage {
    /// Everything that can be done now. What's needed most comes first.
    pub fn commands(&self) -> Vec<Command<Do>> {
        let mut all = Vec::new();
        let Some(Ok(loaded)) = &self.loaded else {
            return all;
        };
        if !self.is_busy() {
            self.add_work(loaded, &mut all);
        }
        if self.view.is_some() {
            for (name, keys, place) in [
                (
                    "Show everything on this plate",
                    commands::FIT,
                    LookFrom::Fit,
                ),
                ("Look from above", commands::FROM_ABOVE, LookFrom::Above),
                ("Show the whole bed", NONE, LookFrom::Bed),
            ] {
                all.push(Command::new(name, keys, Do::LookFrom(place)));
            }
        }
        if !self.is_busy() {
            self.add_plates(loaded, &mut all);
        }
        all
    }

    /// What changes something, or needs the whole page.
    fn add_work(&self, loaded: &Loaded, all: &mut Vec<Command<Do>>) {
        let mut add = |name: &str, keys, what| all.push(Command::new(name, keys, what));
        let (scene, steps) = (&loaded.scene, &loaded.steps);
        if steps.undo.is_some() {
            add("Undo", commands::UNDO, Do::Act(Act::Undo));
        }
        if steps.redo.is_some() {
            add("Redo", commands::REDO, Do::Act(Act::Redo));
        }
        let plate = find_plate(scene, &self.plate);
        if !plate.objects.is_empty() {
            add("Slice", commands::SLICE, Do::Slice);
            let arrange = Do::Act(Act::Do(self.arrange(false)));
            add("Arrange", commands::ARRANGE, arrange);
            if loaded.more {
                let arrange = Do::Act(Act::Do(self.arrange(true)));
                add("Arrange all plates, one filament on each", NONE, arrange);
            }
            add("Check", commands::CHECK, Do::Check);
            if self.view.is_some() {
                add("Measure", commands::MEASURE, Do::Measure);
            }
            add("Pick every part", commands::PICK_ALL, Do::PickAll);
        }
        add("Import here", commands::IMPORT, Do::Files(Files::Import));
        // While measuring, nothing shows which parts are picked, so nothing should change them.
        let picked = match self.measure {
            None => &self.selected[..],
            Some(_) => &[],
        };
        for action in form::actions(scene, picked) {
            if action.possible {
                add(action.name, action.keys, Do::Act(Act::Do(action.edit)));
            }
        }
        if !picked.is_empty() {
            for (name, edit) in form::moves(scene, picked) {
                add(&format!("Move to {name}"), NONE, Do::Act(Act::Do(edit)));
            }
            for item in tool::changes(scene, picked) {
                add(&item.name, NONE, Do::Start((item.make)()));
            }
            if let Some(start) = tool::change_part(scene, picked) {
                add("Change dimensions", NONE, Do::Start(start));
            }
        }
        for item in filaments::starts(scene, picked) {
            add(&item.name, NONE, Do::Start((item.make)()));
        }
        let ask = tool::Ask::new(picked.to_vec());
        add("Ask for a change", NONE, Do::Start(Start::tool(ask)));
        for item in tool::adds() {
            add(
                &format!("Add: {}", item.name),
                NONE,
                Do::Start((item.make)()),
            );
        }
        for item in tool::exports(scene, plate, picked) {
            let keys = match &item.name[..] {
                tool::THIS_PLATE => commands::EXPORT,
                _ => NONE,
            };
            if item.enabled {
                add(
                    &format!("Export: {}", item.name),
                    keys,
                    Do::Files((item.make)()),
                );
            }
        }
        add("Versions", NONE, Do::Show(Dialog::Versions));
        add("Change filaments", NONE, Do::ChangeFilaments);
        add("Add plate", NONE, Do::Act(Act::Do(Edit::AddPlate)));
        let name = plate.name.clone().unwrap_or_default();
        add("Rename plate", NONE, Do::Show(Dialog::RenamePlate { name }));
    }

    /// The ways to the other plates.
    fn add_plates(&self, loaded: &Loaded, all: &mut Vec<Command<Do>>) {
        let plates = &loaded.scene.plates;
        let here = plates.iter().position(|plate| plate.id == self.plate);
        let here = here.unwrap_or(0);
        for (position, plate) in plates.iter().enumerate() {
            let keys = match position {
                _ if position == here => continue,
                _ if position == here + 1 => commands::NEXT_PLATE,
                _ if position + 1 == here => commands::LAST_PLATE,
                _ => NONE,
            };
            let name = format!("Show {}", plate_name(plate, position));
            all.push(Command::new(name, keys, Do::Plate(plate.id.clone())));
        }
        let plate = &plates[here];
        if plate.objects.is_empty() && plates.len() > 1 {
            let edit = Edit::RemovePlate {
                plate: plate.id.clone(),
            };
            all.push(Command::new("Remove plate", NONE, Do::Act(Act::Do(edit))));
        }
    }

    /// Only what's on this plate, or everything there is.
    pub(super) fn arrange(&self, all: bool) -> Edit {
        Edit::Pack {
            plate: (!all).then(|| self.plate.clone()),
            bed: [BED; 2],
            gap: GAP,
            margin: MARGIN,
        }
    }

    /// Does what doesn't change the project, and gives back what does, and what needs a file.
    pub(super) fn begin(
        &mut self,
        engine: &Engine,
        loaded: &Loaded,
        what: Do,
    ) -> (Option<Act>, Option<Files>) {
        let (scene, revision) = (&loaded.scene, loaded.project.current_revision);
        match what {
            Do::Act(act) => return (Some(act), None),
            Do::Files(files) => return (None, Some(files)),
            Do::Start(start) => self.start = Some(start),
            Do::Show(dialog) => self.dialog = Some(dialog),
            Do::ChangeFilaments => {
                self.dialog = Some(Dialog::Filaments(filaments::Rows::new(scene)));
            }
            Do::Check => {
                let settings = Settings::default();
                let checks = Checks::start(engine, scene, revision, &self.plate, settings);
                self.open_card(Card::Checks(checks));
            }
            Do::Measure => self.open_card(Card::Measure(Measure::new(&self.plate, revision))),
            Do::Slice => self.open_card(Card::Slicing(Slicing::new(&self.plate))),
            Do::LookFrom(place) => {
                if let Some(view) = &mut self.view {
                    view.look_from(place);
                }
            }
            Do::PickAll => {
                let plate = find_plate(scene, &self.plate);
                self.selected.clone_from(&plate.objects);
            }
            Do::Plate(id) => self.show_plate(id),
        }
        (None, None)
    }

    /// What a key that was just pressed does.
    pub(super) fn shortcuts(&mut self, ui: &Ui) -> Option<Do> {
        // While something is held, such as a part that's being dragged, only that can change it.
        let held = ui.input(|input| input.pointer.any_down());
        // And a question over the page gets the keys, whoever asks it.
        let asking = ui.memory(|memory| memory.top_modal_layer().is_some());
        if held || asking || ui.ctx().egui_wants_keyboard_input() {
            return None;
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.measure.is_none() {
                self.selected.clear();
            } else if !self.measure.as_mut().is_some_and(Measure::clear) {
                self.measure = None;
            }
        }
        pressed(ui.ctx(), || self.commands())
    }
}

/// Whether arranging everything would be more than arranging one plate.
pub(super) fn has_more(scene: &Scene<i64>) -> bool {
    let plates = scene.plates.iter();
    let used = plates.filter(|plate| !plate.objects.is_empty()).count();
    let mut filaments = BTreeSet::new();
    for object in scene.objects.iter().filter(|object| object.printable) {
        filaments.insert(object.filament);
        filaments.extend(object.face_filaments.values().map(|id| Some(*id)));
    }
    used > 1 || filaments.len() > 1
}
