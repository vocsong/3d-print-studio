//! Asking a language model for a change, the way a person would. The model is made up, and nothing
//! goes over the network.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    sync::{Arc, Condvar, Mutex},
};
use studio_app::{Engine, Reach};
use studio_core::{Error, MemorySecrets, Store};
use studio_printer::link::Trouble;
use studio_providers::web::{Problem, Request, Web, Why};
use studio_reference::repository;

const KEY: &str = "sk-made-up-0123456789";
const HOST: &str = "api.openai.com";

/// Says what the test wants, once it may.
#[derive(Default)]
struct Model {
    answers: Mutex<Vec<Result<Value, Why>>>,
    asked: Mutex<Vec<Value>>,
    more: Condvar,
}

impl Model {
    /// What it says next. Until then it's thinking.
    fn says(&self, answer: Result<Value, Why>) {
        self.answers.lock().unwrap().push(answer);
        self.more.notify_all();
    }

    /// An answer to a question about a project.
    fn suggests(&self, answer: &Value) {
        let message = json!({"role": "assistant", "content": answer.to_string()});
        let choice = json!({"finish_reason": "stop", "message": message});
        self.says(Ok(json!({"choices": [choice]})));
    }
}

impl Web for Model {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        assert_eq!(request.hosts, [HOST]);
        let mut asked = self.asked.lock().unwrap();
        asked.push(request.body.cloned().unwrap_or_default());
        drop(asked);
        let mut answers = self.answers.lock().unwrap();
        while answers.is_empty() {
            answers = self.more.wait(answers).unwrap();
        }
        let answer = answers.remove(0)?;
        into.write_all(answer.to_string().as_bytes()).unwrap();
        Ok(None)
    }
}

fn open_there(folder: &Path) -> (Window, Picked, Arc<Model>) {
    let model = Arc::new(Model::default());
    let web = model.clone();
    let (mut window, picked) = open_often(folder, move |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        let reach = Reach {
            connect: Box::new(|_, _| panic!("there's no printer")),
            web: web.clone(),
            secrets: Arc::new(MemorySecrets::default()),
            look_at: Arc::new(|_| Err(Trouble::Unreachable)),
            clock: Arc::new(|| 0.0),
        };
        Engine::start(store, worker, Some(nowhere), wake)?.with_reach(reach)
    });
    window.run_steps(3);
    (window, picked, model)
}

fn turn_on(window: &mut Window, model: &Model) {
    click(window, "Settings");
    assert!(window.query_by_label("Save and turn on").is_some());
    type_into(window, "Model", "smal-1");
    type_into(window, "Key for the language model", KEY);
    shot(window, "settings-chat");
    click_there(window, "Save and turn on");
    assert!(says(window, "smal-1 at api.openai.com"));
    // The name was wrong. The service says which ones are right.
    click_there(window, "Try it");
    model.says(Ok(json!({"data": [{"id": "large-1"}, {"id": "small-1"}]})));
    wait_until_it_says(window, "There's no model called smal-1 there.");
    click_there(window, "Change it");
    let models = window.get_by_role_and_label(Role::ComboBox, "Models that are there");
    models.click();
    window.run_steps(4);
    click(window, "small-1");
    click_there(window, "Save and turn on");
    click_there(window, "Try it");
    model.says(Ok(json!({"data": [{"id": "small-1"}]})));
    wait_until_it_says(window, "It works. The key is right");
}

#[test]
fn a_suggestion_is_shown_before_it_does_anything() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked, model) = open_there(folder.path());
    let cube = repository().join("rust/reference/inputs/cube-binary.stl");
    import(&mut window, &picked, &cube);
    click(&mut window, "Ask for a change");
    assert!(says(&window, "No language model is on."));
    click(&mut window, "Cancel");

    turn_on(&mut window, &model);
    click(&mut window, "Library");
    window.run_steps(3);
    click(&mut window, "Open cube-binary");
    wait_until(&mut window, |window| !says(window, "Reading the shapes"));
    press(&mut window, "cube-binary");
    click(&mut window, "Ask for a change");
    assert!(says(&window, "Part 1: cube-binary"));
    assert!(says(&window, "Your words go to small-1 at api.openai.com."));
    type_into_many(
        &mut window,
        "What should change?",
        "Drill a hole, and tell me a joke",
    );
    let before = model.asked.lock().unwrap().len();
    click(&mut window, "Send it to api.openai.com");
    assert!(says(&window, "Waiting for an answer"));
    let top = {
        let (_, scene) = saved(folder.path());
        let bounds = scene.objects[0].bounds;
        let middle = |axis: usize| f64::midpoint(bounds.min[axis], bounds.max[axis]);
        [middle(0), middle(1), bounds.max[2]]
    };
    model.suggests(
        &json!({"do": "drill", "part": 1, "start": top, "direction": [0, 0, -1],
                           "diameter": 0.4, "depth": 0.5}),
    );
    wait_until_it_says(&mut window, "Drill a hole in part 1");
    wait_until_it_says(&mut window, "The view shows how it would be.");
    shot(&mut window, "ask-suggestion");
    {
        let asked = model.asked.lock().unwrap();
        assert_eq!(asked.len(), before + 1);
        let text = asked[before].to_string();
        assert!(text.contains("tell me a joke") && text.contains("lowest"));
        assert!(!text.contains("cube-binary") && !text.contains(KEY));
    }
    // Only looking at it changed nothing.
    let (revision, scene) = saved(folder.path());
    assert_eq!((revision, scene.objects[0].report.triangles), (1, 12));
    click(&mut window, "Apply");
    wait_until(&mut window, |window| !says(window, "It suggests"));
    let (revision, scene) = saved(folder.path());
    assert!(revision == 2 && scene.objects[0].report.triangles > 12);

    // What was sent is listed, and can be forgotten.
    click(&mut window, "Settings");
    click_there(&mut window, "What was sent (1)");
    window.run_steps(20);
    assert!(says(
        &window,
        "one part of version 1 of cube-binary, to small-1 at api.openai.com."
    ));
    shot(&mut window, "settings-sent");
    click_there(&mut window, "Forget this list");
    window.run_steps(3);
    assert!(!says(&window, "What was sent"));
}

/// Types into a box with several lines.
fn type_into_many(window: &mut Window, label: &str, text: &str) {
    let role = Role::MultilineTextInput;
    window.get_by_role_and_label(role, label).focus();
    window.run_steps(2);
    window.get_by_role_and_label(role, label).type_text(text);
    window.run_steps(3);
}

#[test]
fn an_answer_that_cannot_be_used_changes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked, model) = open_there(folder.path());
    turn_on(&mut window, &model);
    click(&mut window, "Library");
    let cube = repository().join("rust/reference/inputs/cube-binary.stl");
    import(&mut window, &picked, &cube);
    click(&mut window, "Ask for a change");
    assert!(says(&window, "You haven't picked a part"));
    type_into_many(&mut window, "What should change?", "Make it nicer");
    for (answer, problem) in [
        (
            Ok(json!({"do": "nothing", "why": "Which part?"})),
            "no suggestion for that: Which part?",
        ),
        (
            Ok(json!({"do": "format"})),
            "wasn't a change that Studio can make",
        ),
        (
            Ok(json!({"do": "delete", "parts": [1]})),
            "about a part that you didn't pick",
        ),
        (Err(Why::TooMany), "It was asked too often."),
    ] {
        match answer {
            Ok(answer) => model.suggests(&answer),
            Err(why) => model.says(Err(why)),
        }
        click(&mut window, "Send it to api.openai.com");
        wait_until_it_says(&mut window, problem);
        assert!(says(&window, "Say what should change, then send it."));
    }
    assert_eq!(saved(folder.path()).0, 1);
    // Closing the window doesn't wait for an answer that isn't there.
    click(&mut window, "Send it to api.openai.com");
    let started = std::time::Instant::now();
    drop(window);
    assert!(started.elapsed().as_secs() < 5);
    // Until then the library is still in use, and right after that it isn't.
    let open = || Store::open(folder.path());
    assert!(matches!(open(), Err(Error::InUse)));
    model.says(Err(Why::Late));
    while matches!(open(), Err(Error::InUse)) {
        assert!(started.elapsed().as_secs() < 30);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// After a backup was restored, Studio opens the library again. A question that's still on its way
/// keeps the old one open.
#[test]
fn starting_over_waits_for_an_answer() {
    let folder = tempfile::tempdir().unwrap();
    let place = tempfile::tempdir().unwrap();
    let (mut window, picked, model) = open_there(folder.path());
    turn_on(&mut window, &model);
    *picked.lock().unwrap() = Some(place.path().to_owned());
    click_there(&mut window, "Make a backup…");
    wait_until_it_says(&mut window, ".studio-backup is complete.");
    let backup = std::fs::read_dir(place.path()).unwrap().next();
    *picked.lock().unwrap() = Some(backup.unwrap().unwrap().path());
    click_there(&mut window, "Restore a backup…");
    click(&mut window, "Restore it");
    wait_until_it_says(&mut window, "Another library is ready.");
    click_there(&mut window, "Try it");
    click(&mut window, "Start over now");
    assert!(says(&window, "Studio is opening your library…"));
    window.run_steps(5);
    assert!(says(&window, "Studio is opening your library…"));
    model.says(Err(Why::Late));
    wait_until_it_says(&mut window, "Your library is empty.");
    assert!(!says(&window, "couldn't open"));
}
