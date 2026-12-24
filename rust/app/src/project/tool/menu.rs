//! The menus that tools start from.

use super::{Form, Part, blocks::Text, cuts, mend};
use crate::project::Files;
use eframe::egui::{Button, Ui};
use studio_edit::How;
use studio_export::Export;
use studio_scene::{Base, Object, Plate, Scene};

/// What was picked from a menu.
pub enum Start {
    Tool(Box<dyn Form>),
    /// Asks for a file first. `onto` is the object to put it on.
    Picture {
        onto: Option<u32>,
    },
}

impl Start {
    pub fn tool(form: impl Form + 'static) -> Self {
        Self::Tool(Box::new(form))
    }
}

/// One thing in a menu, and what comes of it.
pub struct Item<'a, T> {
    pub name: String,
    about: &'static str,
    /// There's a line above it.
    apart: bool,
    pub enabled: bool,
    pub make: Box<dyn Fn() -> T + 'a>,
}

impl<'a, T> Item<'a, T> {
    pub fn new(name: impl Into<String>, make: impl Fn() -> T + 'a) -> Self {
        Self {
            name: name.into(),
            about: "",
            apart: false,
            enabled: true,
            make: Box::new(make),
        }
    }

    fn about(self, about: &'static str) -> Self {
        Self { about, ..self }
    }

    fn apart(self) -> Self {
        Self {
            apart: true,
            ..self
        }
    }

    fn only_if(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }
}

fn show<T>(ui: &mut Ui, items: Vec<Item<'_, T>>) -> Option<T> {
    let mut chosen = None;
    for item in items {
        if item.apart {
            ui.separator();
        }
        let mut button = ui.add_enabled(item.enabled, Button::new(item.name));
        if !item.about.is_empty() {
            button = button.on_hover_text(item.about);
        }
        if button.clicked() {
            chosen = Some((item.make)());
        }
    }
    chosen
}

/// Everything that can be added to a plate.
pub fn adds() -> Vec<Item<'static, Start>> {
    let parts = Base::all().into_iter();
    let parts = parts.map(|base| Item::new(base.name(), move || Start::tool(Part::new(base))));
    let others = [
        Item::new("Text", || Start::tool(Text::new(None))).apart(),
        Item::new("Picture…", || Start::Picture { onto: None }),
    ];
    parts.chain(others).collect()
}

pub fn show_add(ui: &mut Ui) -> Option<Start> {
    let menu = ui.menu_button("Add", |ui| show(ui, adds()));
    menu.inner.flatten()
}

/// The ways to save something for other programs, or for Studio on another computer. Without picked
/// parts it's the whole plate.
pub fn exports<'a>(
    scene: &Scene<i64>,
    plate: &'a Plate,
    selected: &'a [u32],
) -> Vec<Item<'a, Files>> {
    let some = !plate.objects.is_empty();
    let whole = move || {
        let plate = Some(plate.id.clone());
        Files::Export(Export::ThreeMf { plate })
    };
    let about = "Everything, to open here again or in a slicer";
    let mut all = vec![Item::new(THIS_PLATE, whole).about(about).only_if(some)];
    if scene.plates.len() > 1 {
        let every = || Files::Export(Export::ThreeMf { plate: None });
        let about = "Other programs show the plates next to each other";
        let any = !scene.objects.is_empty();
        all.push(
            Item::new("All plates as 3MF", every)
                .about(about)
                .only_if(any),
        );
    }
    let (what, objects) = if selected.is_empty() {
        ("This plate", &plate.objects[..])
    } else {
        ("Picked parts", selected)
    };
    let offer = |name: &str, about, make: fn(Vec<u32>) -> Export| {
        let make = move || Files::Export(make(objects.to_vec()));
        Item::new(format!("{what} as {name}"), make)
            .about(about)
            .only_if(some)
    };
    all.push(
        offer("STL", "Only the shape, for any slicer", |objects| {
            Export::Stl { objects }
        })
        .apart(),
    );
    all.push(offer("STEP", "Exact shapes, for CAD programs", |objects| {
        Export::Step { objects }
    }));
    all.push(offer(
        "GLB",
        "With colours and pictures, to show it",
        |objects| Export::Glb { objects },
    ));
    let about = "With all its versions, to open it in Studio on another computer";
    all.push(
        Item::new("The whole project", || Files::Save)
            .about(about)
            .apart(),
    );
    all
}

pub const THIS_PLATE: &str = "This plate as 3MF";

pub fn show_export(
    ui: &mut Ui,
    scene: &Scene<i64>,
    plate: &Plate,
    selected: &[u32],
) -> Option<Files> {
    let menu = ui.menu_button("Export", |ui| show(ui, exports(scene, plate, selected)));
    menu.inner.flatten()
}

fn only<'a>(scene: &'a Scene<i64>, selected: &[u32]) -> Option<&'a Object<i64>> {
    let [id] = selected else { return None };
    scene.objects.iter().find(|object| object.id == *id)
}

/// Everything that can be done to the shapes of the picked objects.
pub fn changes<'a>(scene: &'a Scene<i64>, selected: &'a [u32]) -> Vec<Item<'a, Start>> {
    let Some(object) = only(scene, selected) else {
        let ways = [
            ("Join them", How::Join),
            ("Cut one out of another", How::Subtract),
            ("Keep only the overlap", How::Overlap),
        ];
        let ways = ways.map(|(name, how)| {
            Item::new(name, move || {
                Start::tool(mend::Together::new(selected.to_vec(), how))
            })
        });
        return ways.into();
    };
    let onto = Some(object.id);
    vec![
        Item::new("Cut in two", || Start::tool(cuts::Cut::new(object))),
        Item::new("Drill a hole", || Start::tool(cuts::Drill::new(object))),
        Item::new("Cut an opening", || Start::tool(cuts::Opening::new(object))),
        Item::new("Add a base", || Start::tool(cuts::Foot::new(object))),
        Item::new("Put text on it", || Start::tool(Text::new(Some(object)))),
        Item::new("Put a picture on it…", move || Start::Picture { onto }),
        Item::new("Split into pieces", || {
            Start::tool(mend::Split::new(object))
        })
        .apart(),
        Item::new("Remove pieces", || Start::tool(mend::Pieces::new(object))),
        Item::new("Repair", || Start::tool(mend::Fix::new(object))),
        Item::new("Simplify", || Start::tool(mend::Simplify::new(object))),
    ]
}

/// To change what a part was made from, if it was made here.
pub fn change_part(scene: &Scene<i64>, selected: &[u32]) -> Option<Start> {
    only(scene, selected)
        .and_then(Part::change)
        .map(Start::tool)
}

pub fn show_change(ui: &mut Ui, scene: &Scene<i64>, selected: &[u32]) -> Option<Start> {
    let row = ui.horizontal(|ui| {
        let menu = ui.menu_button("Change shape", |ui| show(ui, changes(scene, selected)));
        let part = change_part(scene, selected);
        let part = part.filter(|_| ui.button("Change dimensions").clicked());
        menu.inner.flatten().or(part)
    });
    row.inner
}
