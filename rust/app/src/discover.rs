//! Models on the web: looking for them, and keeping links to them. Studio never takes files from a
//! site. The user gets those there, and brings them in with a note about where they're from.

mod made;

use crate::{
    ChooseFile, Go,
    engine::Engine,
    exports::Exports,
    imports::Imports,
    theme::{self, field, main_button, named_button},
};
use eframe::egui::{self, CollapsingHeader, Id, Key, Modal, RichText, Ui};
use studio_core::{Record, RecordId};
use studio_providers::{
    MOST_EVIDENCE, MOST_NOTE, Notes, Page, Search, Service, Site,
    bookmarks::{Bookmark, add_bookmark, bookmarks, delete_bookmark, set_bookmark},
    search::{From, MOST_LETTERS, Results, Route},
};
use studio_scene::Origin;

/// The longest link that's looked at.
const MOST_OF_A_LINK: usize = 8192;

#[derive(Default)]
pub struct DiscoverPage {
    /// Whether it shows models that are made, and not those that are there.
    making: bool,
    made: made::MadePage,
    words: String,
    /// None of them means all.
    sites: Vec<Site>,
    search: Option<Search>,
    link: String,
    loaded: Option<Loaded>,
    dialog: Option<Dialog>,
    problem: Option<String>,
}

/// What the page shows, read again when something changes.
struct Loaded {
    changes: u64,
    kept: Vec<Record<Bookmark>>,
    /// Whether any service on the web is on.
    any_service: bool,
}

enum Dialog {
    Notes(Box<NotesForm>),
    Delete { id: RecordId, name: String },
}

struct NotesForm {
    id: RecordId,
    page: Page,
    title: String,
    creator: String,
    licence: String,
    evidence: String,
    problem: Option<String>,
}

/// What a button on a model wants.
enum Wish {
    Keep(Page, Notes),
    Import(Page, Notes),
    Edit(RecordId),
    Delete(RecordId),
}

fn name_of(page: &Page, notes: &Notes) -> String {
    let title = notes.title.clone();
    title.unwrap_or_else(|| format!("Model {} on {}", page.id, page.site.name()))
}

fn origin(page: &Page, notes: &Notes) -> Origin {
    let Notes {
        title,
        creator,
        licence,
        evidence,
    } = notes.clone();
    Origin {
        site: page.site.name().to_owned(),
        page: Some(page.url().to_owned()),
        title,
        creator,
        licence,
        evidence,
        generated: false,
    }
}

impl NotesForm {
    fn new(kept: &Record<Bookmark>) -> Self {
        let Bookmark { page, notes } = kept.body.clone();
        Self {
            id: kept.id,
            page,
            title: notes.title.unwrap_or_default(),
            creator: notes.creator.unwrap_or_default(),
            licence: notes.licence.unwrap_or_default(),
            evidence: notes.evidence.unwrap_or_default(),
            problem: None,
        }
    }

    fn notes(&self) -> Notes {
        let text = |text: &String| Some(text.clone());
        Notes {
            title: text(&self.title),
            creator: text(&self.creator),
            licence: text(&self.licence),
            evidence: text(&self.evidence),
        }
    }
}

impl DiscoverPage {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        imports: &mut Imports,
        exports: &mut Exports,
        choose_file: &mut ChooseFile,
    ) -> Option<Go> {
        self.load(engine);
        ui.heading("Find a model");
        ui.horizontal(|ui| {
            for (making, name) in [(false, "Look for one"), (true, "Have one made")] {
                if ui.selectable_label(self.making == making, name).clicked() {
                    self.making = making;
                }
            }
        });
        if self.making {
            return self.made.show(ui, engine, exports, choose_file);
        }
        ui.weak(
            "Studio finds pages of models and keeps links to them. It never takes files from a \
             site. Get a file there yourself, look at what its licence allows, and import it here. \
             Then Studio remembers where it came from.",
        );
        ui.add_space(6.0);
        let mut go = self.show_search(ui, engine);
        theme::sometimes(ui, |ui| {
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
        });
        let results = self.search.as_ref().map(Search::now);
        let mut wish = results.and_then(|results| self.show_results(ui, &results));
        ui.add_space(10.0);
        wish = self.show_kept(ui, engine).or(wish);
        match wish {
            None => {}
            Some(Wish::Keep(page, notes)) => self.keep(engine, &page, &notes),
            Some(Wish::Import(page, notes)) => {
                let origin = origin(&page, &notes);
                imports.choose(engine, choose_file, None, Some(origin));
            }
            Some(Wish::Edit(id)) => {
                let form = self.kept(id).map(|kept| Box::new(NotesForm::new(kept)));
                self.dialog = form.map(Dialog::Notes);
            }
            Some(Wish::Delete(id)) => {
                let name = |kept: &Record<Bookmark>| name_of(&kept.body.page, &kept.body.notes);
                let name = self.kept(id).map(name);
                self.dialog = name.map(|name| Dialog::Delete { id, name });
            }
        }
        self.show_dialog(ui, engine);
        if go.is_some() {
            // Its answers would come after nobody looks any more.
            self.search = None;
        }
        go.take()
    }

    fn load(&mut self, engine: &Engine) {
        let changes = engine.changes();
        if self.loaded.as_ref().is_some_and(|l| l.changes == changes) {
            return;
        }
        let read = || {
            let mut any_service = false;
            for service in Service::SEARCH {
                any_service |= engine.connections.get(service)?.on;
            }
            Ok::<_, studio_core::Error>(Loaded {
                changes,
                kept: bookmarks(&engine.store)?,
                any_service,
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

    fn kept(&self, id: RecordId) -> Option<&Record<Bookmark>> {
        let kept = &self.loaded.as_ref()?.kept;
        kept.iter().find(|kept| kept.id == id)
    }

    fn keep(&mut self, engine: &Engine, page: &Page, notes: &Notes) {
        let done = engine.step(|changes| add_bookmark(changes, page, notes));
        self.problem = done.err().map(|error| error.to_string());
    }

    fn show_search(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Go> {
        let mut go = None;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let words = field(ui, "What are you looking for?", &mut self.words, MOST_LETTERS);
            let enter = words.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            ui.horizontal_wrapped(|ui| {
                for site in Site::ALL {
                    let mut on = self.sites.contains(&site);
                    if ui.checkbox(&mut on, site.name()).changed() {
                        self.sites.retain(|known| *known != site);
                        if on {
                            self.sites.push(site);
                        }
                    }
                }
            });
            ui.weak("Without a choice, Studio looks at all of them.");
            let any = !self.words.trim().is_empty();
            let look = ui.add_enabled_ui(any, |ui| main_button(ui, "Search"));
            if any && (enter || look.inner.clicked()) {
                match engine.search(&self.words, &self.sites) {
                    Ok(search) => (self.search, self.problem) = (Some(search), None),
                    Err(error) => self.problem = Some(error.to_string()),
                }
            }
            if self.loaded.as_ref().is_some_and(|l| !l.any_service) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        "No search service is on, so Studio only looks through the models you kept.",
                    );
                    if ui.button("Choose a search service").clicked() {
                        go = Some(Go::Settings);
                    }
                });
            }
        });
        go
    }

    fn show_results(&self, ui: &mut Ui, results: &Results) -> Option<Wish> {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.strong("Found");
            if results.done {
                ui.weak(match results.found.len() {
                    0 => "Nothing. Try fewer words, or keep a link that you found yourself.".into(),
                    1 => "One model".to_owned(),
                    more => format!("{more} models"),
                });
            } else {
                ui.spinner();
                ui.weak("Still looking…");
            }
        });
        let mut wish = None;
        for found in &results.found {
            let (page, notes) = (&found.page, &found.notes);
            // It may have been kept, changed or deleted since.
            let kept = self.loaded.iter().flat_map(|loaded| &loaded.kept);
            let kept = { kept }.find(|kept| kept.body.page.is_same(page));
            if let Some(kept) = kept {
                let Bookmark { page, notes } = &kept.body;
                wish = show_model(ui, page, notes, Some(kept.id), false).or(wish);
            } else if !matches!(found.from, From::Kept(_)) {
                wish = show_model(ui, page, notes, None, false).or(wish);
            }
        }
        let title = if results
            .coverage
            .iter()
            .any(|c| failed(c.own) || failed(c.index))
        {
            RichText::new("Where Studio looked. Not everything worked.").color(theme::WARNING)
        } else {
            RichText::new("Where Studio looked")
        };
        CollapsingHeader::new(title)
            .id_salt("coverage")
            .show(ui, |ui| {
                for site in &results.coverage {
                    let mut ways = Vec::new();
                    if site.own != Route::Never {
                        ways.push(format!("Its own search {}.", route(site.own)));
                    }
                    ways.push(format!("The web search {}.", route(site.index)));
                    ui.label(format!("{}: {}", site.site.name(), ways.join(" ")));
                }
            });
        wish
    }

    /// The models that the user kept, and a way to add one.
    fn show_kept(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Wish> {
        ui.separator();
        ui.strong("Models you kept");
        ui.horizontal(|ui| {
            let button = 110.0;
            ui.allocate_ui(egui::vec2(ui.available_width() - button, 0.0), |ui| {
                field(
                    ui,
                    "A link to a model's page",
                    &mut self.link,
                    MOST_OF_A_LINK,
                );
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                let any = !self.link.trim().is_empty();
                let keep = ui.add_enabled_ui(any, |ui| ui.button("Keep the link"));
                if !keep.inner.clicked() {
                    return;
                }
                match Page::read(self.link.trim()) {
                    Some(page) => {
                        self.keep(engine, &page, &Notes::default());
                        if self.problem.is_none() {
                            self.link.clear();
                        }
                    }
                    None => {
                        let sites = Site::ALL.map(Site::name);
                        let text = format!(
                            "That isn't the page of one model on a site that Studio knows. Those \
                             are {} and {}.",
                            sites[..5].join(", "),
                            sites[5]
                        );
                        self.problem = Some(text);
                    }
                }
            });
        });
        let loaded = self.loaded.as_ref()?;
        if loaded.kept.is_empty() {
            ui.weak("None yet.");
        }
        let mut wish = None;
        for kept in &loaded.kept {
            let Bookmark { page, notes } = &kept.body;
            wish = show_model(ui, page, notes, Some(kept.id), true).or(wish);
        }
        wish
    }

    fn show_dialog(&mut self, ui: &Ui, engine: &Engine) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("model notes")).frame(theme::dialog());
        let shown = modal.show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            match &mut dialog {
                Dialog::Notes(form) => show_notes(ui, engine, form),
                Dialog::Delete { id, name } => {
                    ui.strong(format!("Delete the link to {name}?"));
                    ui.weak("What you imported from there stays in your library.");
                    let mut done = false;
                    ui.horizontal(|ui| {
                        if main_button(ui, "Delete it").clicked() {
                            let deleted = engine.step(|changes| delete_bookmark(changes, *id));
                            self.problem = deleted.err().map(|error| error.to_string());
                            done = true;
                        }
                        done |= ui.button("Keep it").clicked();
                    });
                    done
                }
            }
        });
        if !shown.inner && !shown.should_close() {
            self.dialog = Some(dialog);
        }
    }
}

/// Says whether it's done.
fn show_notes(ui: &mut Ui, engine: &Engine, form: &mut NotesForm) -> bool {
    ui.strong("About this model");
    ui.hyperlink_to(form.page.url(), form.page.url());
    field(ui, "Title", &mut form.title, MOST_NOTE);
    field(ui, "Who made it", &mut form.creator, MOST_NOTE);
    field(ui, "Licence", &mut form.licence, MOST_NOTE);
    field(
        ui,
        "How you know the licence",
        &mut form.evidence,
        MOST_EVIDENCE,
    );
    ui.weak("Studio can't check these. It keeps them with every file you import from here on.");
    if let Some(problem) = &form.problem {
        ui.colored_label(theme::ERROR, problem);
    }
    let mut done = false;
    ui.horizontal(|ui| {
        if main_button(ui, "Save").clicked() {
            match engine.step(|changes| set_bookmark(changes, form.id, &form.notes())) {
                Ok(()) => done = true,
                Err(error) => form.problem = Some(error.to_string()),
            }
        }
        done |= ui.button("Close").clicked();
    });
    done
}

/// One model. `whole` is for the list of those that are kept.
fn show_model(
    ui: &mut Ui,
    page: &Page,
    notes: &Notes,
    kept: Option<RecordId>,
    whole: bool,
) -> Option<Wish> {
    let name = name_of(page, notes);
    let mut wish = None;
    let about = |ui: &mut Ui| {
        let creator = notes.creator.as_deref();
        let by = creator.map_or(String::new(), |creator| format!(" · by {creator}"));
        let licence = notes.licence.as_deref();
        let licence = licence.map_or("Licence not known".to_owned(), |l| format!("Licence: {l}"));
        let state = if kept.is_some() && !whole {
            " · Kept"
        } else {
            ""
        };
        let text = format!("{}{by} · {licence}{state}", page.site.name());
        ui.add(egui::Label::new(RichText::new(text).weak()).truncate());
    };
    theme::row(ui, &name, about, |ui| {
        // Screen readers need to know which one each button is for.
        let button = |ui: &mut Ui, text: &str| named_button(ui, text, &format!("{text}: {name}"));
        match kept {
            None => {
                if button(ui, "Keep it") {
                    wish = Some(Wish::Keep(page.clone(), notes.clone()));
                }
            }
            Some(id) => {
                if whole && button(ui, "Delete") {
                    wish = Some(Wish::Delete(id));
                }
                if whole && button(ui, "Edit") {
                    wish = Some(Wish::Edit(id));
                }
                if button(ui, "Import its file") {
                    wish = Some(Wish::Import(page.clone(), notes.clone()));
                }
            }
        }
        if button(ui, "Open the page") {
            ui.ctx().open_url(egui::OpenUrl::new_tab(page.url()));
        }
    });
    wish
}

fn failed(route: Route) -> bool {
    matches!(route, Route::Failed(_))
}

fn route(route: Route) -> String {
    match route {
        Route::Never => "isn't there".to_owned(),
        Route::Off => "is off".to_owned(),
        Route::Asking => "is still looking".to_owned(),
        Route::Done { found: 0, .. } => "found nothing".to_owned(),
        Route::Done { found, .. } => format!("found {found}"),
        Route::Failed(why) => {
            let why = why.to_string();
            format!("didn't work. {}", why.trim_end_matches('.'))
        }
    }
}
