//! Everything that can be done, to find by its name. What's done often also has a key.

use crate::theme::{self, field};
use eframe::egui::{
    Button, Context, Event, Id, Key, KeyboardShortcut, Modal, Modifiers, Response, Role,
    ScrollArea, Ui, WidgetInfo, vec2,
};
use std::cmp::Reverse;

/// Keys that do something. Any of them will do, and the first one is shown.
pub type Keys = &'static [KeyboardShortcut];

const fn alone(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::NONE, key)
}

/// With Ctrl, or with ⌘ on a Mac.
const fn with(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}

const fn shifted(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), key)
}

pub const NONE: Keys = &[];
pub const SEARCH: Keys = &[with(Key::K)];
pub const LIBRARY: Keys = &[with(Key::Num1)];
pub const DISCOVER: Keys = &[with(Key::Num2)];
pub const HISTORY: Keys = &[with(Key::Num3)];
pub const PRINTERS: Keys = &[with(Key::Num4)];
pub const FILAMENT: Keys = &[with(Key::Num5)];
pub const SETTINGS: Keys = &[with(Key::Num6), with(Key::Comma)];
pub const NEW: Keys = &[with(Key::N)];
pub const IMPORT: Keys = &[with(Key::O)];
pub const FIND: Keys = &[with(Key::F)];

pub const UNDO: Keys = &[with(Key::Z)];
pub const REDO: Keys = &[with(Key::Y), shifted(Key::Z)];
pub const PICK_ALL: Keys = &[with(Key::A)];
pub const COPY: Keys = &[with(Key::D)];
pub const DELETE: Keys = &[alone(Key::Delete), alone(Key::Backspace)];
pub const GROUP: Keys = &[with(Key::G)];
pub const UNGROUP: Keys = &[shifted(Key::G)];
pub const ARRANGE: Keys = &[alone(Key::A)];
pub const CHECK: Keys = &[alone(Key::C)];
pub const MEASURE: Keys = &[alone(Key::M)];
pub const SLICE: Keys = &[with(Key::R)];
pub const EXPORT: Keys = &[with(Key::E)];
pub const FIT: Keys = &[alone(Key::F)];
pub const FROM_ABOVE: Keys = &[alone(Key::T)];
pub const NEXT_PLATE: Keys = &[alone(Key::PageDown)];
pub const LAST_PLATE: Keys = &[alone(Key::PageUp)];

/// All of them, for the settings.
const LIST: [(&str, &[(&str, Keys)]); 2] = [
    (
        "Everywhere",
        &[
            ("Search for anything you can do", SEARCH),
            ("Go to the library", LIBRARY),
            ("Go to finding a model", DISCOVER),
            ("Go to the history", HISTORY),
            ("Go to the printers", PRINTERS),
            ("Go to the filament", FILAMENT),
            ("Go to the settings", SETTINGS),
            ("Begin a new project", NEW),
            ("Import a model", IMPORT),
            ("Search the library", FIND),
        ],
    ),
    (
        "In a project",
        &[
            ("Undo the last change", UNDO),
            ("Do it again", REDO),
            ("Pick every part", PICK_ALL),
            ("Copy the picked parts", COPY),
            ("Delete the picked parts", DELETE),
            ("Group them", GROUP),
            ("Ungroup them", UNGROUP),
            ("Arrange the plate", ARRANGE),
            ("Check the plate", CHECK),
            ("Measure something", MEASURE),
            ("Slice the plate", SLICE),
            ("Export the plate as 3MF", EXPORT),
            ("Show everything on the plate", FIT),
            ("Look from above", FROM_ABOVE),
            ("Next plate", NEXT_PLATE),
            ("Previous plate", LAST_PLATE),
        ],
    ),
];

/// Something that the user can do now.
pub struct Command<T> {
    pub name: String,
    pub keys: Keys,
    pub act: T,
}

impl<T> Command<T> {
    pub fn new(name: impl Into<String>, keys: Keys, act: T) -> Self {
        Self {
            name: name.into(),
            keys,
            act,
        }
    }

    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> Command<U> {
        Command {
            name: self.name,
            keys: self.keys,
            act: change(self.act),
        }
    }
}

/// A button that also says which keys do the same. Those aren't a part of its name.
pub fn with_keys(ui: &mut Ui, button: Button<'_>, name: &str, keys: Keys) -> Response {
    let keys = keys.first().map(|keys| ui.ctx().format_shortcut(keys));
    let button = ui.add(button.shortcut_text(keys.unwrap_or_default()));
    let enabled = ui.is_enabled();
    button.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    button
}

/// What the key that was just pressed does.
pub fn pressed<T>(context: &Context, commands: impl FnOnce() -> Vec<Command<T>>) -> Option<T> {
    let is_key = |event: &Event| matches!(event, Event::Key { pressed: true, .. });
    if !context.input(|input| input.events.iter().any(is_key)) {
        // Most of the time. Then nobody has to find out what could be done.
        return None;
    }
    let commands = commands();
    let mut all = Vec::new();
    for (position, command) in commands.iter().enumerate() {
        all.extend(command.keys.iter().map(|keys| (*keys, position)));
    }
    // A key with Shift would count as the one without.
    all.sort_by_key(|(keys, _)| Reverse(keys.modifiers.shift));
    let mut found = None;
    context.input_mut(|input| {
        input.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            let same = |keys: &KeyboardShortcut| {
                keys.logical_key == *key && modifiers.matches_logically(keys.modifiers)
            };
            let hit = all.iter().find(|(keys, _)| same(keys));
            if let Some((_, position)) = hit {
                // Whoever holds a key down wants most things only once.
                let again =
                    [UNDO, REDO, NEXT_PLATE, LAST_PLATE].contains(&commands[*position].keys);
                if !repeat || again {
                    found.get_or_insert(*position);
                }
            }
            hit.is_none()
        });
    });
    commands.into_iter().nth(found?).map(|command| command.act)
}

/// Those that have all of these words in their name. Names that begin with them come first.
fn search<T>(commands: Vec<Command<T>>, words: &str) -> Vec<Command<T>> {
    let words = words.trim().to_lowercase();
    let mut found: Vec<_> = commands
        .into_iter()
        .filter_map(|command| {
            let name = command.name.to_lowercase();
            let all = words.split_whitespace().all(|word| name.contains(word));
            let place = if name.starts_with(&words) {
                0
            } else if name.contains(&format!(" {words}")) {
                1
            } else {
                2
            };
            all.then_some((place, command))
        })
        .collect();
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, command)| command).collect()
}

/// The box to search in.
#[derive(Default)]
pub struct Palette {
    pub words: String,
    /// Which of those that were found.
    chosen: usize,
}

pub enum Answer<T> {
    Open,
    Closed,
    Chosen(T),
}

impl Palette {
    pub fn show<T>(&mut self, context: &Context, commands: Vec<Command<T>>) -> Answer<T> {
        let mut found = search(commands, &self.words);
        let last = found.len().saturating_sub(1);
        let (up, down, enter) = context.input_mut(|input| {
            let mut key = |key| input.consume_key(Modifiers::NONE, key);
            (key(Key::ArrowUp), key(Key::ArrowDown), key(Key::Enter))
        });
        self.chosen = match (up, down) {
            (true, _) => self.chosen.saturating_sub(1),
            (_, true) => self.chosen + 1,
            _ => self.chosen,
        }
        .min(last);
        let mut clicked = None;
        let modal = Modal::new(Id::unique("commands")).frame(theme::dialog());
        let shown = modal.show(context, |ui| {
            ui.set_width(520.0);
            let words = field(ui, "What do you want to do?", &mut self.words, 100);
            words.request_focus();
            if words.changed() {
                self.chosen = 0;
                ui.ctx().request_repaint();
            }
            let list = ScrollArea::vertical()
                .max_height(380.0)
                .auto_shrink([false, true]);
            list.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (position, command) in found.iter().enumerate() {
                    let here = position == self.chosen;
                    let row = Button::selectable(here, &command.name);
                    let row = row.min_size(vec2(ui.available_width(), 0.0));
                    let row = with_keys(ui, row, &command.name, command.keys);
                    if here && (up || down) {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        clicked = Some(position);
                    }
                }
                if found.is_empty() {
                    ui.weak("Nothing here is called that.");
                }
            });
        });
        let chosen = clicked.or((enter && !found.is_empty()).then_some(self.chosen));
        match chosen {
            Some(position) => Answer::Chosen(found.swap_remove(position).act),
            None if shown.should_close() => Answer::Closed,
            None => Answer::Open,
        }
    }
}

/// Every key there is, for the settings.
pub fn show_keys(ui: &mut Ui) {
    ui.columns_const(|columns: &mut [Ui; 2]| {
        for (ui, (place, all)) in columns.iter_mut().zip(LIST) {
            ui.weak(place);
            for (name, keys) in all {
                ui.horizontal(|ui| {
                    let all = keys.iter().map(|keys| ui.ctx().format_shortcut(keys));
                    let all: Vec<_> = all.collect();
                    ui.monospace(all.join(" or "));
                    ui.label(*name);
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn no_two_things_have_the_same_key() {
        let mut seen = HashSet::new();
        for (name, keys) in LIST.iter().flat_map(|(_, all)| all.iter()) {
            assert!(!keys.is_empty(), "{name}");
            for keys in *keys {
                assert!(seen.insert(format!("{keys:?}")), "{name}");
            }
        }
    }

    #[test]
    fn names_are_found_by_their_words() {
        let names = [
            "Add: Box",
            "Copy",
            "Open Box of screws",
            "Boxes",
            "Export: STL",
        ];
        let find = |words: &str| {
            let all = names.iter().map(|name| Command::new(*name, NONE, ()));
            let found = search(all.collect(), words).into_iter();
            found.map(|command| command.name).collect::<Vec<_>>()
        };
        assert_eq!(find(""), names);
        assert_eq!(find("BOX"), ["Boxes", "Add: Box", "Open Box of screws"]);
        assert_eq!(find(" screws box "), ["Open Box of screws"]);
        assert!(find("lamp").is_empty());
    }
}
