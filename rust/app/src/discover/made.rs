//! Models that Meshy makes from words or a picture, for credits.

use crate::{
    Choose, ChooseFile, Go,
    engine::{Engine, Working},
    exports::Exports,
    text::{ago_seconds, count},
    theme::{self, main_button, named_button},
};
use eframe::egui::{
    ColorImage, ComboBox, Id, Label, Margin, Modal, ProgressBar, RichText, TextEdit, TextureHandle,
    TextureOptions, Ui,
};
use image::{ImageReader, Limits as ReadLimits};
use std::{collections::HashMap, fs::File, io::Cursor, io::Read as _};
use studio_core::{AssetId, Error, Record, RecordId, Store};
use studio_providers::{
    MAKERS, MOST_PICTURE, MOST_WORDS, MeshyConnection, PRICES, PRICES_FROM, Wanted, WishPicture,
    made::{Made, State},
};
use studio_scene::Origin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum From {
    #[default]
    Words,
    Picture,
    Colours,
}

#[derive(Default)]
pub struct MadePage {
    from: From,
    words: String,
    maker: usize,
    colours: bool,
    /// A file that the user chose, with its name.
    picture: Option<(String, Vec<u8>)>,
    /// What gets colours.
    of: Option<RecordId>,
    loaded: Option<Loaded>,
    /// The user has to say yes before anything is ordered.
    asking: Option<Order>,
    pictures: HashMap<i64, Preview>,
    problem: Option<String>,
}

/// What the page shows, read again when something changes.
struct Loaded {
    /// Of the library, and of the orders.
    changes: (u64, u64),
    meshy: MeshyConnection,
    /// Credits today, and this month.
    used: [u64; 2],
    all: Vec<Record<Made>>,
}

struct Order {
    wanted: Wanted,
    /// Kept in the library once it's really ordered.
    picture: Option<(String, Vec<u8>)>,
    credits: u32,
    /// What the user saw when they were asked.
    meshy: MeshyConnection,
}

enum Preview {
    Reading(Working<ColorImage>),
    Shown(TextureHandle),
    Nothing,
}

enum Wish {
    Import(RecordId),
    Save(AssetId, String),
    Colours(RecordId),
    Look(RecordId),
    NeverArrived(RecordId),
}

/// What it's called: the user's own words, or the name of the picture.
fn name_of(wanted: &Wanted) -> String {
    match wanted {
        Wanted::Words { words, .. } => words.clone(),
        Wanted::Picture { name, .. } => name.clone(),
        Wanted::Colours { words, .. } => format!("Colours: {words}"),
    }
}

/// The same, but it can be the name of a file.
fn file_name(wanted: &Wanted) -> String {
    let plain = |c: char| c.is_alphanumeric() || " -_".contains(c);
    let name = name_of(wanted).replace(|c| !plain(c), " ");
    let words: Vec<_> = name.split_whitespace().collect();
    let name: String = words.join(" ").chars().take(40).collect();
    if name.is_empty() {
        "Generated model".to_owned()
    } else {
        name.trim_end().to_owned()
    }
}

/// The picture comes from elsewhere, so it can't be larger than it should.
fn read_picture(store: &Store, file: AssetId) -> Result<ColorImage, Error> {
    const LARGEST: u32 = 2048;
    let odd = |_| Error::Job("The picture can't be read.".to_owned());
    let bytes = store.read_asset(file)?;
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = ReadLimits::default();
    limits.max_image_width = Some(LARGEST);
    limits.max_image_height = Some(LARGEST);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().map_err(odd)?.thumbnail(256, 256).to_rgba8();
    let size = [picture.width() as usize, picture.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, picture.as_raw()))
}

impl MadePage {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        exports: &mut Exports,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        self.load(engine);
        ui.weak(
            "Meshy makes models from words or a picture. That costs credits at Meshy, and the \
             result is more of a figure than an exact part. Closing Studio doesn't stop what's \
             being made.",
        );
        ui.add_space(6.0);
        let meshy = self.loaded.as_ref()?.meshy.clone();
        let mut go = None;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if meshy.on {
                self.show_form(ui, &meshy, choose_file);
            } else {
                ui.label("Meshy is off. You need an account there, and a key.");
                if ui.button("Turn it on under Settings").clicked() {
                    go = Some(Go::Settings);
                }
            }
        });
        theme::sometimes(ui, |ui| {
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
        });
        ui.add_space(6.0);
        let wish = self.show_all(ui, engine);
        match wish {
            None => {}
            Some(Wish::Import(id)) => self.import(engine, id),
            Some(Wish::Save(file, name)) => {
                exports.choose_copy(engine, choose_file, file, &name, "glb");
            }
            Some(Wish::Colours(id)) => {
                (self.from, self.of) = (From::Colours, Some(id));
                self.words.clear();
            }
            Some(Wish::Look(id)) => self.settled(engine.workshop.look_for(id)),
            Some(Wish::NeverArrived(id)) => self.settled(engine.workshop.never_arrived(id)),
        }
        self.ask(ui, engine);
        go
    }

    fn settled(&mut self, done: Result<(), Error>) {
        self.problem = done.err().map(|error| error.to_string());
    }

    fn load(&mut self, engine: &Engine) {
        let changes = (engine.changes(), engine.workshop.changes());
        if self.loaded.as_ref().is_some_and(|l| l.changes == changes) {
            return;
        }
        let read = || {
            Ok::<_, Error>(Loaded {
                changes,
                meshy: engine.connections.meshy()?,
                used: engine.workshop.used()?,
                all: engine.workshop.list()?,
            })
        };
        match read() {
            Ok(loaded) => self.loaded = Some(loaded),
            Err(error) => {
                self.problem = Some(error.to_string());
                if let Some(loaded) = &mut self.loaded {
                    loaded.changes = changes;
                }
            }
        }
    }

    fn get(&self, id: RecordId) -> Option<&Made> {
        let all = &self.loaded.as_ref()?.all;
        all.iter().find(|one| one.id == id).map(|one| &one.body)
    }

    fn show_form(&mut self, ui: &mut Ui, meshy: &MeshyConnection, choose_file: &mut ChooseFile) {
        ui.horizontal(|ui| {
            for (from, name) in [
                (From::Words, "From words"),
                (From::Picture, "From a picture"),
            ] {
                if ui.selectable_label(self.from == from, name).clicked() {
                    self.from = from;
                }
            }
            if self.from == From::Colours {
                let _ = ui.selectable_label(true, "Give it colours");
            }
        });
        let words = |ui: &mut Ui, text: &str, words: &mut String| {
            let label = ui.small(text);
            let words = TextEdit::multiline(words)
                .char_limit(MOST_WORDS)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(8, 7));
            ui.add(words).labelled_by(label.id);
        };
        match self.from {
            From::Words => words(ui, "What should it be?", &mut self.words),
            From::Picture => {
                ui.horizontal(|ui| {
                    if ui.button("Choose a picture…").clicked() {
                        self.choose_picture(choose_file);
                    }
                    if let Some((name, _)) = &self.picture {
                        ui.label(name);
                    }
                });
                ui.weak(
                    "A PNG or JPEG of up to 10 MiB. One thing in front of a plain wall is best.",
                );
            }
            From::Colours => {
                let name = self.of.and_then(|id| self.get(id));
                let name = name.map_or("It's gone".to_owned(), |made| name_of(&made.wanted));
                ui.label(format!("For: {name}"));
                words(
                    ui,
                    "Which colours, and what is it made of?",
                    &mut self.words,
                );
            }
        }
        if self.from != From::Colours {
            ui.horizontal(|ui| {
                let label = ui.label("Made by");
                ComboBox::from_id_salt("maker")
                    .selected_text(MAKERS[self.maker].name)
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for (at, maker) in MAKERS.iter().enumerate() {
                            ui.selectable_value(&mut self.maker, at, maker.name);
                        }
                    })
                    .response
                    .labelled_by(label.id);
                ui.checkbox(&mut self.colours, "With colours");
            });
        }
        let wanted = self.wanted();
        // Without a wish there's still a price to look at.
        let example = wanted.clone().unwrap_or_else(|| Wanted::Words {
            words: String::new(),
            maker: MAKERS[self.maker].id.to_owned(),
            colours: self.colours,
        });
        let colouring = Wanted::Colours {
            of: 0,
            words: String::new(),
        };
        let priced = if self.from == From::Colours {
            &colouring
        } else {
            &example
        };
        let Some(credits) = priced.credits() else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("This costs {credits} credits."));
            ui.weak(format!("Going by Meshy's price list of {PRICES_FROM}."));
            ui.hyperlink_to("Look at it", PRICES);
        });
        let button = format!("Order it for {credits} credits…");
        let order = ui.add_enabled_ui(wanted.is_some(), |ui| main_button(ui, &button));
        if order.inner.clicked()
            && let Some(wanted) = wanted
        {
            self.problem = None;
            self.asking = Some(Order {
                picture: self.picture.clone().filter(|_| self.from == From::Picture),
                wanted,
                credits,
                meshy: meshy.clone(),
            });
        }
    }

    /// What the form says, if nothing is missing.
    fn wanted(&self) -> Option<Wanted> {
        let words = self.words.trim().to_owned();
        let maker = MAKERS[self.maker].id.to_owned();
        let colours = self.colours;
        match self.from {
            From::Words => (!words.is_empty()).then_some(Wanted::Words {
                words,
                maker,
                colours,
            }),
            From::Picture => {
                let (name, _) = self.picture.as_ref()?;
                Some(Wanted::Picture {
                    // It isn't in the library yet.
                    file: 0,
                    name: name.clone(),
                    maker,
                    colours,
                })
            }
            From::Colours => {
                let of = self.of?.0;
                (!words.is_empty()).then_some(Wanted::Colours { of, words })
            }
        }
    }

    fn choose_picture(&mut self, choose_file: &mut ChooseFile) {
        let Some(path) = choose_file(Choose::Picture) else {
            return;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let read = || {
            let mut bytes = Vec::new();
            let file = File::open(&path)?;
            file.take(MOST_PICTURE + 1).read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        };
        self.problem = None;
        match read() {
            Err(error) => self.problem = Some(format!("{name}: {error}")),
            Ok(bytes) if WishPicture::read(bytes.clone()).is_none() => {
                let text = "Meshy can't use that. It takes PNG and JPEG pictures of up to 10 MiB, \
                            at least 32 pixels wide and high and at most 8192.";
                self.problem = Some(text.to_owned());
            }
            Ok(bytes) => self.picture = Some((name.into_owned(), bytes)),
        }
    }

    /// The last question before it costs something.
    fn ask(&mut self, ui: &Ui, engine: &Engine) {
        let Some(order) = self.asking.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("order a model")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            ui.strong(format!("Order this for {} credits?", order.credits));
            ui.label(match &order.wanted {
                Wanted::Picture { name, .. } => format!("The picture {name} goes to Meshy."),
                _ => "Your words go to Meshy.".to_owned(),
            });
            if let Some(words) = order.wanted.words() {
                ui.add(Label::new(RichText::new(format!("“{words}”")).weak()).wrap());
            }
            ui.weak(
                "Studio can't take it back afterwards. If the answer gets lost, it never orders a \
                 second time by itself.",
            );
            let mut choice = None;
            ui.horizontal(|ui| {
                let name = format!("Order it for {} credits", order.credits);
                if main_button(ui, &name).clicked() {
                    choice = Some(true);
                }
                if ui.button("Not now").clicked() {
                    choice = Some(false);
                }
            });
            choice
        });
        match shown.inner {
            Some(true) => {
                let done = send(engine, order);
                if done.is_ok() {
                    self.words.clear();
                    (self.picture, self.of, self.from) = (None, None, From::Words);
                }
                self.settled(done);
            }
            Some(false) => {}
            None if shown.should_close() => {}
            None => self.asking = Some(order),
        }
    }

    fn import(&mut self, engine: &Engine, id: RecordId) {
        let made = self.get(id).cloned();
        let Some((made, file)) = made.and_then(|made| Some((made.clone(), made.model?))) else {
            return;
        };
        let origin = Origin {
            site: "Meshy".to_owned(),
            page: None,
            title: Some(name_of(&made.wanted)),
            creator: None,
            licence: None,
            evidence: Some("Meshy's terms say what you may do with it.".to_owned()),
            generated: true,
        };
        let name = format!("{}.glb", file_name(&made.wanted));
        engine.import_kept(AssetId(file), name, origin);
    }

    fn show_all(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Wish> {
        let loaded = self.loaded.as_ref()?;
        ui.horizontal(|ui| {
            ui.strong("What was made");
            let [day, month] = loaded.used;
            if month > 0 {
                let (day, month) = (count(day as usize), count(month as usize));
                ui.weak(format!("{day} credits today, {month} this month"));
            }
        });
        if loaded.all.is_empty() {
            ui.weak("Nothing yet.");
        }
        let mut wish = None;
        for one in &loaded.all {
            let picture = one.body.picture;
            let picture = picture.and_then(|file| preview(ui, engine, &mut self.pictures, file));
            let can_be_coloured = engine.workshop.can_be_coloured(&one.body);
            let asked = show_one(ui, one, picture.as_ref(), can_be_coloured);
            wish = asked.or(wish);
        }
        wish
    }
}

/// Orders what the user agreed to.
fn send(engine: &Engine, order: Order) -> Result<(), Error> {
    let mut wanted = order.wanted;
    if let (Wanted::Picture { file, name, .. }, Some((_, bytes))) = (&mut wanted, order.picture) {
        *file = engine.workshop.keep_picture(bytes, name)?;
    }
    engine.workshop.order(wanted, order.credits, &order.meshy)?;
    Ok(())
}

/// The picture of something, once it's read.
fn preview(
    ui: &Ui,
    engine: &Engine,
    pictures: &mut HashMap<i64, Preview>,
    file: i64,
) -> Option<TextureHandle> {
    let known = pictures.entry(file).or_insert_with(|| {
        let read = move |store: &Store, _: &dyn Fn() -> Result<(), Error>| {
            read_picture(store, AssetId(file))
        };
        Preview::Reading(engine.work(false, read))
    });
    if let Preview::Reading(work) = known
        && let Some(answer) = work.answer()
    {
        *known = answer.map_or(Preview::Nothing, |picture| {
            let name = format!("made {file}");
            Preview::Shown(ui.ctx().load_texture(name, picture, TextureOptions::LINEAR))
        });
    }
    match known {
        Preview::Shown(picture) => Some(picture.clone()),
        Preview::Reading(_) | Preview::Nothing => None,
    }
}

fn show_one(
    ui: &mut Ui,
    one: &Record<Made>,
    picture: Option<&TextureHandle>,
    can_be_coloured: bool,
) -> Option<Wish> {
    let (id, made) = (one.id, &one.body);
    let name = name_of(&made.wanted);
    let mut wish = None;
    let about = |ui: &mut Ui| {
        let what = match made.state {
            State::Waiting => "About to be sent",
            State::Sending => "Being sent to Meshy…",
            State::Making => "Meshy is making it…",
            State::Fetching => "Getting its files…",
            State::Ready => "Ready",
            State::Failed => "It wasn't made",
            State::Unclear => "Did it arrive?",
        };
        let cost = match made.used {
            Some(used) => format!("cost {} credits", count(used as usize)),
            None => format!("{} credits", count(made.credits as usize)),
        };
        let when = ago_seconds(made.ordered as f64);
        let warn = matches!(made.state, State::Failed | State::Unclear);
        let colour = if warn { theme::WARNING } else { theme::TEXT };
        ui.colored_label(colour, what);
        ui.weak(format!("Ordered {when} · {cost}"));
        if made.state == State::Making {
            let percent = f32::from(made.percent);
            let bar = ProgressBar::new(percent / 100.0).text(format!("{percent:.0}%"));
            ui.add(bar.desired_width(240.0));
        }
        if let Some(note) = &made.note {
            ui.add(Label::new(note).wrap());
        }
    };
    theme::row_with(ui, picture, &name, about, |ui| {
        // Screen readers need to know which one each button is for.
        let button = |ui: &mut Ui, text: &str| named_button(ui, text, &format!("{text}: {name}"));
        match made.state {
            State::Ready => {
                if button(ui, "Import it") {
                    wish = Some(Wish::Import(id));
                }
                if let Some(file) = made.model
                    && button(ui, "Save the file")
                {
                    wish = Some(Wish::Save(AssetId(file), file_name(&made.wanted)));
                }
                if can_be_coloured && button(ui, "Give it colours") {
                    wish = Some(Wish::Colours(id));
                }
            }
            State::Unclear => {
                if button(ui, "It wasn't made") {
                    wish = Some(Wish::NeverArrived(id));
                }
                if made.is_looking() {
                    ui.spinner();
                } else if button(ui, "Look in my account") {
                    wish = Some(Wish::Look(id));
                }
            }
            _ => {}
        }
    });
    wish
}
