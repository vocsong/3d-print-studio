//! Asking a language model. The one here is made up, and nothing goes over the network.

use serde_json::{Value, json};
use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};
use studio_core::{MemorySecrets, ProjectId, Secret, Secrets, Store};
use studio_providers::{
    ChatPlace, Connections, Service,
    chat::{About, Trouble, forget_sent, sent, suggest, try_out},
    web::{Key, Problem, Request, Web, Why},
};

const KEY: &str = "sk-made-up-0123456789";
const HOME: &str = "https://api.example.com/v1";

/// Answers with what it was given, and keeps what it was asked.
#[derive(Default)]
struct Model {
    answer: Mutex<Option<Result<Value, Problem>>>,
    asked: Mutex<Vec<(String, Option<Value>)>>,
    /// What was on the list of questions while it was asked.
    noted: Mutex<Vec<bool>>,
    store: Mutex<Option<Arc<Store>>>,
}

impl Model {
    fn will_say(&self, answer: Result<Value, Problem>) {
        *self.answer.lock().unwrap() = Some(answer);
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl Web for Model {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        let Some(Key::Bearer(key)) = request.key else {
            panic!("no key");
        };
        assert_eq!(key.reveal(), KEY);
        assert_eq!((request.hosts.len(), request.moves), (1, 0));
        assert!(
            request
                .url
                .starts_with(&format!("https://{}/", request.hosts[0]))
        );
        assert!(request.within <= Duration::from_secs(25) && request.most <= 1024 * 1024);
        let body = request.body.cloned();
        let text = format!("{}{body:?}", request.url);
        assert!(!text.contains(KEY));
        self.asked
            .lock()
            .unwrap()
            .push((request.url.to_owned(), body));
        if let Some(store) = &*self.store.lock().unwrap() {
            let noted = sent(store).unwrap();
            let waiting = noted.first().is_some_and(|one| !one.body.answered);
            self.noted.lock().unwrap().push(waiting);
        }
        let answer = self
            .answer
            .lock()
            .unwrap()
            .take()
            .expect("asked once too often");
        into.write_all(answer?.to_string().as_bytes()).unwrap();
        Ok(None)
    }
}

struct Place {
    store: Arc<Store>,
    secrets: Arc<MemorySecrets>,
    connections: Connections,
    model: Model,
    _folder: tempfile::TempDir,
}

fn chat(url: &str, model: &str) -> ChatPlace {
    ChatPlace {
        url: url.to_owned(),
        model: model.to_owned(),
    }
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

fn place() -> Place {
    let folder = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(folder.path()).unwrap());
    let secrets = Arc::new(MemorySecrets::default());
    let connections = Connections::new(store.clone(), secrets.clone());
    let model = Model::default();
    *model.store.lock().unwrap() = Some(store.clone());
    Place {
        store,
        secrets,
        connections,
        model,
        _folder: folder,
    }
}

const ABOUT: About = About {
    project: ProjectId(7),
    revision: 3,
    parts: 2,
};

impl Place {
    fn turned_on() -> Self {
        let place = place();
        let key = secret(KEY);
        let chat = chat(HOME, "small-1");
        place.connections.turn_on_chat(&chat, Some(&key)).unwrap();
        place
    }

    fn ask(&self, question: &Value) -> Result<Value, Trouble> {
        let version = self.connections.chat().unwrap().version;
        let (store, connections) = (&self.store, &self.connections);
        suggest(
            store,
            connections,
            &self.model,
            &version,
            &ABOUT,
            "Do it.",
            question,
        )
    }

    /// What was sent: whether it was answered, newest first.
    fn answered(&self) -> Vec<bool> {
        let all = sent(&self.store).unwrap().into_iter();
        all.map(|one| one.body.answered).collect()
    }
}

/// An answer with this text in it.
fn says(content: &str) -> Value {
    json!({"choices": [{
        "finish_reason": "stop",
        "message": {"role": "assistant", "content": content, "tool_calls": [], "refusal": null},
    }]})
}

#[test]
fn one_question_gets_one_answer() {
    let place = Place::turned_on();
    place.model.will_say(Ok(says(r#" {"do": "arrange"} "#)));
    let answer = place.ask(&json!({"asked": "tidy up"})).unwrap();
    assert_eq!(answer, json!({"do": "arrange"}));
    let asked = place.model.asked.lock().unwrap();
    let (url, body) = &asked[0];
    assert_eq!(url, "https://api.example.com/v1/chat/completions");
    assert_eq!(
        body.as_ref().unwrap(),
        &json!({
            "model": "small-1",
            "response_format": {"type": "json_object"},
            "max_tokens": 1400,
            "messages": [
                {"role": "system", "content": "Do it."},
                {"role": "user", "content": r#"{"asked":"tidy up"}"#},
            ],
        })
    );
    drop(asked);
    // It was on the list before it was sent.
    assert_eq!(*place.model.noted.lock().unwrap(), [true]);
    let known = &sent(&place.store).unwrap()[0].body;
    assert_eq!((known.project, known.revision, known.parts), (7, 3, 2));
    assert_eq!(
        (&known.host[..], &known.model[..]),
        ("api.example.com", "small-1")
    );
    assert!(known.answered);

    // OpenAI calls the limit something else.
    let openai = ChatPlace {
        model: "small-1".to_owned(),
        ..ChatPlace::default()
    };
    let turn_on = |key: Option<&Secret>| place.connections.turn_on_chat(&openai, key);
    turn_on(Some(&secret(KEY))).unwrap();
    place.model.will_say(Ok(says("{}")));
    place.ask(&json!({})).unwrap();
    let asked = place.model.asked.lock().unwrap();
    let body = asked[1].1.as_ref().unwrap();
    assert_eq!(body["max_completion_tokens"], 1400);
    assert!(body.get("max_tokens").is_none());
}

#[test]
fn only_a_plain_answer_counts() {
    let place = Place::turned_on();
    let with = |change: &dyn Fn(&mut Value)| {
        let mut answer = says("{}");
        change(&mut answer);
        answer
    };
    let long = format!(r#"{{"a": "{}"}}"#, "x".repeat(17_000));
    let odd = [
        json!([]),
        json!({"choices": []}),
        with(&|a| a["choices"] = json!([a["choices"][0], a["choices"][0]])),
        with(&|a| a["choices"][0]["finish_reason"] = json!("length")),
        with(&|a| a["choices"][0]["message"]["role"] = json!("tool")),
        with(&|a| a["choices"][0]["message"]["tool_calls"] = json!([{"name": "run"}])),
        with(&|a| a["choices"][0]["message"]["refusal"] = json!("No.")),
        with(&|a| a["choices"][0]["message"]["content"] = json!(null)),
        says(""),
        says("Sure! {}"),
        says("```json\n{}\n```"),
        says(r#"{"a": 1, "a": 2}"#),
        says(&long),
        says(&format!(r#"{{"key": "{KEY}"}}"#)),
        // The same key, written in another way.
        says(&format!(r#"{{"key": "\u0073{}"}}"#, &KEY[1..])),
    ];
    let many = odd.len();
    for answer in odd {
        place.model.will_say(Ok(answer.clone()));
        let refused = place.ask(&json!({}));
        assert!(
            matches!(refused, Err(Trouble::Unclear)),
            "{answer}: {refused:?}"
        );
    }
    // They all came, so it's certain that the questions arrived.
    assert_eq!(place.answered(), vec![true; many]);
}

#[test]
fn it_is_never_asked_twice_and_says_what_is_not_certain() {
    let place = Place::turned_on();
    let problem = |why: Why, status: Option<u16>| Problem {
        status,
        ..Problem::from(why)
    };
    for (problem, arrived) in [
        (problem(Why::Late, None), false),
        (problem(Why::Network, None), false),
        (problem(Why::Key, Some(401)), true),
        (problem(Why::Down, Some(500)), true),
        (problem(Why::TooLong, None), true),
        (problem(Why::Odd, None), true),
    ] {
        let before = place.model.asked();
        place.model.will_say(Err(problem));
        let refused = place.ask(&json!({})).unwrap_err();
        assert!(matches!(refused, Trouble::Problem(found) if found == problem));
        assert_eq!(place.model.asked(), before + 1);
        assert_eq!(place.answered()[0], arrived, "{problem:?}");
    }
    // What never left isn't on the list of what was sent.
    let before = place.answered();
    let offline = Problem {
        unsent: true,
        ..problem(Why::Network, None)
    };
    for problem in [
        problem(Why::Name, None),
        problem(Why::Certificate, None),
        offline,
    ] {
        assert!(problem.unsent);
        place.model.will_say(Err(problem));
        place.ask(&json!({})).unwrap_err();
        assert_eq!(place.answered(), before, "{problem:?}");
    }
}

#[test]
fn nothing_is_sent_that_the_user_did_not_agree_to() {
    let place = Place::turned_on();
    let version = place.connections.chat().unwrap().version;
    let ask = |question: &Value| {
        let (store, connections) = (&place.store, &place.connections);
        suggest(
            store,
            connections,
            &place.model,
            &version,
            &ABOUT,
            "",
            question,
        )
    };
    assert!(matches!(ask(&json!({"asked": KEY})), Err(Trouble::Key)));
    assert!(matches!(ask(&json!({KEY: 1})), Err(Trouble::Key)));
    let much = json!({"asked": "x".repeat(45_000)});
    assert!(matches!(ask(&much), Err(Trouble::TooMuch)));

    // Another model is something else, even at the same place.
    let other = chat(HOME, "large-1");
    place.connections.turn_on_chat(&other, None).unwrap();
    assert!(matches!(ask(&json!({})), Err(Trouble::Changed)));
    place.connections.turn_off(Service::Chat).unwrap();
    assert!(matches!(place.ask(&json!({})), Err(Trouble::Changed)));
    assert_eq!((place.model.asked(), place.answered().len()), (0, 0));
}

#[test]
fn a_key_only_goes_to_its_own_address() {
    let place = Place::turned_on();
    let turn_on = |url: &str, model: &str, key: Option<&Secret>| {
        place.connections.turn_on_chat(&chat(url, model), key)
    };
    let now = || place.connections.chat().unwrap().place;
    let refused = turn_on("https://other.example.com/v1", "small-1", None).unwrap_err();
    assert!(refused.to_string().contains("new address"), "{refused}");
    assert_eq!(now(), chat(HOME, "small-1"));

    // The same address, written differently.
    turn_on(" HTTPS://API.Example.com/v1/ ", " small-2 ", None).unwrap();
    assert_eq!(now(), chat(HOME, "small-2"));
    turn_on("https://other.example.com", "small-1", Some(&secret("new"))).unwrap();
    assert_eq!(now().url, "https://other.example.com");
    let saved: Value = place.store.setting("connection.chat").unwrap().unwrap();
    let key = place.secrets.get(saved["key"].as_str().unwrap()).unwrap();
    assert_eq!(key.unwrap().reveal(), "new");

    let key = secret(KEY);
    for (url, model) in [
        ("http://api.example.com/v1", "a"),
        ("https://localhost/v1", "a"),
        ("https://10.0.0.1/v1", "a"),
        ("https://api.example.com:8080/v1", "a"),
        ("https://me@api.example.com/v1", "a"),
        ("https://api.example.com/v1?a=b", "a"),
        ("https://api.example.com/v1#a", "a"),
        ("https://api.example.com/a//b", "a"),
        ("https://api.example.com/../b", "a"),
        ("https://api.example.com/a%2Fb", "a"),
        ("https://api.example.com/1/2/3/4/5/6/7/8/9", "a"),
        (HOME, ""),
        (HOME, "-a"),
        (HOME, "a b"),
        (HOME, &"a".repeat(121)),
        (HOME, KEY),
        (&format!("{HOME}/{KEY}"), "a"),
    ] {
        assert!(turn_on(url, model, Some(&key)).is_err(), "{url} {model}");
    }
    assert_eq!(now().url, "https://other.example.com");
}

#[test]
fn trying_it_out_says_which_models_are_there() {
    let place = Place::turned_on();
    let models = |names: &[&str]| {
        let all: Vec<_> = names.iter().map(|name| json!({"id": name})).collect();
        Ok(json!({"object": "list", "data": all}))
    };
    let out = || try_out(&place.connections, &place.model);
    place.model.will_say(models(&["tiny", "small-1"]));
    out().unwrap();
    let echo = format!("ft:{KEY}");
    place.model.will_say(models(&["tiny", &echo, "large"]));
    let Err(Trouble::NoModel(names)) = out() else {
        panic!("it isn't there");
    };
    assert_eq!(names, ["large", "tiny"]);
    place.model.will_say(Ok(json!({"models": []})));
    assert!(matches!(out(), Err(Trouble::Problem(p)) if p.why == Why::Odd));
    let asked = place.model.asked.lock().unwrap();
    for (url, body) in &*asked {
        assert_eq!(
            (&url[..], body),
            ("https://api.example.com/v1/models", &None)
        );
    }
    drop(asked);
    // It's not about a project, so it isn't on the list.
    assert!(place.answered().is_empty());
}

#[test]
fn the_last_hundred_questions_are_listed() {
    let place = Place::turned_on();
    *place.model.store.lock().unwrap() = None;
    for _ in 0..103 {
        place.model.will_say(Ok(says("{}")));
        place.ask(&json!({})).unwrap();
    }
    let all = sent(&place.store).unwrap();
    assert_eq!(all.len(), 100);
    assert!(all.windows(2).all(|two| two[0].id > two[1].id));
    place.store.save(forget_sent).unwrap();
    assert!(sent(&place.store).unwrap().is_empty());
}
