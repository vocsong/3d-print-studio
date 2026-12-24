//! Looking for models on the web, keeping links to them, and importing a file that was found there.
//! The services are made up, and nothing goes over the network.

mod common;

use common::*;
use eframe::egui::{Key, Modifiers, OutputCommand};
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    sync::{Arc, Condvar, Mutex},
};
use studio_app::{Engine, Reach};
use studio_core::{MemorySecrets, Store};
use studio_printer::link::Trouble;
use studio_providers::web::{Key as WebKey, Problem, Request, Web, Why};
use studio_reference::repository;

const KEY: &str = "a-made-up-key";
const CLIP: &str = "https://www.printables.com/model/99-clip";
const FOUND: &str = "Cable clip";
/// A model page that somebody found without Studio.
const DRAGON: &str = "https://www.thingiverse.com/thing:42";

/// A search engine that knows one model, and waits until it may answer.
#[derive(Default)]
struct Engines {
    asked: Mutex<Vec<String>>,
    may_answer: Mutex<bool>,
    more: Condvar,
}

impl Engines {
    fn answer(&self) {
        *self.may_answer.lock().unwrap() = true;
        self.more.notify_all();
    }
}

impl Web for Engines {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        let Some(WebKey::Header(_, key)) = request.key else {
            panic!("only Brave is on");
        };
        assert_eq!(key.reveal(), KEY);
        self.asked.lock().unwrap().push(request.url.to_owned());
        let mut may = self.may_answer.lock().unwrap();
        while !*may {
            may = self.more.wait(may).unwrap();
        }
        drop(may);
        if request.url.contains("thangs") {
            return Err(Why::TooMany.into());
        }
        let results: Value = if request.url.contains("printables") {
            json!([{"url": CLIP, "title": FOUND}])
        } else {
            json!([])
        };
        let answer = json!({"type": "search", "web": {"results": results}});
        into.write_all(answer.to_string().as_bytes()).unwrap();
        Ok(None)
    }
}

fn open_there(folder: &Path) -> (Window, Picked, Arc<Engines>) {
    let engines = Arc::new(Engines::default());
    let web = engines.clone();
    let (mut window, picked) = open_with(folder, move |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        let reach = Reach {
            connect: Box::new(|_, _| panic!("there's no printer")),
            web,
            secrets: Arc::new(MemorySecrets::default()),
            look_at: Arc::new(|_| Err(Trouble::Unreachable)),
            clock: Arc::new(|| 0.0),
        };
        Engine::start(store, worker, Some(nowhere), wake)?.with_reach(reach)
    });
    window.run_steps(3);
    (window, picked, engines)
}

/// Clicks a button and says which page the browser would open.
fn opened(window: &mut Window, label: &str) -> Option<String> {
    window.get_by_label(label).click();
    for _ in 0..4 {
        window.step();
        let commands = &window.output().platform_output.commands;
        let link = commands.iter().find_map(|command| match command {
            OutputCommand::OpenUrl(link) => Some(link.url.clone()),
            _ => None,
        });
        if link.is_some() {
            return link;
        }
    }
    None
}

#[test]
fn a_model_from_the_web_stays_with_where_it_is_from() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked, engines) = open_there(folder.path());
    click(&mut window, "Find a model");
    // Without a service it only looks at what was kept.
    type_into(&mut window, "What are you looking for?", "clip");
    click(&mut window, "Search");
    assert!(says(&window, "Nothing. Try fewer words"));
    assert!(engines.asked.lock().unwrap().is_empty());
    shot(&mut window, "discover-off");

    click(&mut window, "Choose a search service");
    type_into(&mut window, "Key for Brave Search", &format!(" {KEY}\n"));
    shot(&mut window, "settings-key");
    press_first(&mut window, "Save the key and turn on");
    assert!(window.query_by_label("Turn off: Brave Search").is_some());
    assert!(window.query_by_label("Key for MyMiniFactory").is_some());

    click(&mut window, "Find a model");
    assert!(!says(&window, "No search service is on"));
    type_into(&mut window, "What are you looking for?", "cable clip");
    window.key_combination_modifiers(Modifiers::NONE, &[Key::Enter]);
    window.run_steps(3);
    assert!(says(&window, "Still looking"));
    engines.answer();
    wait_for(&mut window, "One model");
    assert_eq!(engines.asked.lock().unwrap().len(), 6);
    click(&mut window, "Where Studio looked. Not everything worked.");
    window.run_steps(20);
    assert!(says(&window, "Printables: The web search found 1."));
    let busy = "Thangs: The web search didn't work. It was asked too often. Try again in a while.";
    assert!(says(&window, busy));
    let both = "MyMiniFactory: Its own search is off. The web search found nothing.";
    assert!(says(&window, both));
    shot(&mut window, "discover-found");
    let page = "https://www.printables.com/model/99";
    let open = format!("Open the page: {FOUND}");
    assert_eq!(opened(&mut window, &open).as_deref(), Some(page));

    // It's kept once, and shows up in both lists.
    click(&mut window, &format!("Keep it: {FOUND}"));
    assert_eq!(window.query_all_by_label(FOUND).count(), 2);
    click_there(&mut window, &format!("Edit: {FOUND}"));
    type_into(&mut window, "Who made it", "Ann");
    type_into(&mut window, "Licence", "CC BY 4.0");
    type_into(
        &mut window,
        "How you know the licence",
        "It says so on the page",
    );
    shot(&mut window, "discover-notes");
    click(&mut window, "Save");
    assert!(says(&window, "by Ann · Licence: CC BY 4.0"));

    *picked.lock().unwrap() = Some(repository().join("rust/reference/inputs/cube-binary.stl"));
    press_last(&mut window, &format!("Import its file: {FOUND}"));
    click(&mut window, "Import");
    wait_for(&mut window, "cube-binary.stl is in your library.");
    let origin = saved(folder.path()).1.imports[0].origin.clone().unwrap();
    assert_eq!(
        (&origin.site[..], origin.page.as_deref()),
        ("Printables", Some(page))
    );
    assert_eq!(origin.title.as_deref(), Some(FOUND));
    assert_eq!(origin.creator.as_deref(), Some("Ann"));
    assert_eq!(origin.licence.as_deref(), Some("CC BY 4.0"));

    // Without the link, the project still knows.
    click_there(&mut window, &format!("Delete: {FOUND}"));
    click(&mut window, "Delete it");
    assert!(says(&window, "None yet."));
    click(&mut window, "Library");
    window.run_steps(3);
    click(&mut window, "Details of cube-binary");
    assert!(says(
        &window,
        "Cable clip by Ann, from Printables. Licence: CC BY 4.0"
    ));
    assert!(says(&window, "About the licence: It says so on the page"));
    shot(&mut window, "details-origin");
    assert_eq!(opened(&mut window, "Open its page").as_deref(), Some(page));
}

/// Both services have a button with this name.
fn press_first(window: &mut Window, label: &str) {
    window
        .get_all_by_label(label)
        .next()
        .unwrap()
        .scroll_to_me();
    window.run_steps(12);
    window.get_all_by_label(label).next().unwrap().click();
    window.run_steps(4);
}

#[test]
fn a_link_that_somebody_found_can_be_kept() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, ..) = open_there(folder.path());
    click(&mut window, "Find a model");
    for bad in [
        "https://example.org/thing:42",
        "thingiverse",
        "https://www.thingiverse.com/",
    ] {
        type_into(&mut window, "A link to a model's page", bad);
        click(&mut window, "Keep the link");
        assert!(says(&window, "That isn't the page of one model"), "{bad}");
    }
    type_into(
        &mut window,
        "A link to a model's page",
        &format!(" {DRAGON}/files?x "),
    );
    click(&mut window, "Keep the link");
    assert!(!says(&window, "That isn't the page"));
    let name = "Model 42 on Thingiverse";
    assert!(says(&window, name) && says(&window, "Licence not known"));
    let open = format!("Open the page: {name}");
    assert_eq!(opened(&mut window, &open).as_deref(), Some(DRAGON));

    // It can be found by what's in the link.
    type_into(&mut window, "What are you looking for?", "thing 42");
    click(&mut window, "Thangs");
    click(&mut window, "Search");
    assert!(says(&window, "Nothing. Try fewer words"));
    click(&mut window, "Thangs");
    click(&mut window, "Thingiverse");
    click(&mut window, "Search");
    assert!(says(&window, "One model"));
    shot(&mut window, "discover-kept");

    drop(window);
    let store = Store::open(folder.path()).unwrap();
    let kept = studio_providers::bookmarks::bookmarks(&store).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].body.page.url(), DRAGON);
}

#[test]
fn a_service_can_be_turned_off_again() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _, engines) = open_there(folder.path());
    click(&mut window, "Settings");
    type_into(&mut window, "Key for Brave Search", "two words");
    press_first(&mut window, "Save the key and turn on");
    assert!(says(&window, "A key has up to 1,024 letters"));
    type_into(&mut window, "Key for Brave Search", KEY);
    press_first(&mut window, "Save the key and turn on");
    assert!(!says(&window, "A key has up to"));
    shot(&mut window, "settings-on");
    click(&mut window, "Turn off: Brave Search");
    click(&mut window, "Turn on: Brave Search");
    click(&mut window, "Use another key: Brave Search");
    click(&mut window, "Leave the key as it is");
    click(&mut window, "Forget the key: Brave Search");
    assert!(window.query_by_label("Turn on: Brave Search").is_none());

    click(&mut window, "Find a model");
    assert!(says(&window, "No search service is on"));
    type_into(&mut window, "What are you looking for?", "clip");
    click(&mut window, "Search");
    assert!(engines.asked.lock().unwrap().is_empty());
}
