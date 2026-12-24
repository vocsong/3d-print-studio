//! Models that are made for credits. Meshy is made up here, and nothing goes over the network.

use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};
use studio_core::{AssetId, MemorySecrets, Record, RecordId, Secret, Store};
use studio_providers::{
    Connections, Limits, Service, Wanted,
    made::{Made, State, Workshop},
    web::{Key, Problem, Request, Web, Why},
};

const KEY: &str = "msy-made-up-0123456789";
/// 2026-12-24, 10:20:30 UTC.
const MORNING: i64 = 1_798_107_630;
const DAY: i64 = 86_400;

type Answer = Result<Value, Problem>;

/// Meshy, as far as Studio can tell.
#[derive(Default)]
struct Meshy {
    /// What it says to orders. Without one it makes something.
    orders: Mutex<Vec<Answer>>,
    /// What it says about a task, again and again.
    tasks: Mutex<HashMap<String, Answer>>,
    files: Mutex<HashMap<String, Result<Vec<u8>, Problem>>>,
    list: Mutex<Vec<Value>>,
    heard: Mutex<Vec<(String, Option<Value>)>>,
    /// Orders get no answer until this is false.
    slow: Mutex<bool>,
    go_on: Condvar,
    /// Files come a byte at a time, and never end.
    drips: AtomicBool,
}

impl Meshy {
    fn orders(&self) -> usize {
        let heard = self.heard.lock().unwrap();
        heard.iter().filter(|(_, body)| body.is_some()).count()
    }

    fn say(&self, task: &str, answer: Answer) {
        self.tasks.lock().unwrap().insert(task.to_owned(), answer);
    }

    fn is_done(&self, task: &str, credits: u32) {
        self.say(task, Ok(finished(task, credits)));
    }

    fn be_slow(&self, slow: bool) {
        *self.slow.lock().unwrap() = slow;
        self.go_on.notify_all();
    }
}

fn working(task: &str, percent: u32) -> Value {
    json!({"id": task, "status": "IN_PROGRESS", "progress": percent, "consumed_credits": 20,
           "output": null, "finished_at": null, "expires_at": null, "task_error": null})
}

fn finished(task: &str, credits: u32) -> Value {
    json!({
        "id": task, "status": "SUCCEEDED", "progress": 100, "consumed_credits": credits,
        "finished_at": (MORNING + 60) * 1000, "expires_at": (MORNING + 30 * DAY) * 1000,
        "output": {
            "model_urls": {"glb": format!("https://assets.meshy.ai/{task}.glb?Signature=x")},
            "thumbnail_url": format!("https://assets.meshy.ai/{task}.png?Signature=x"),
        },
    })
}

fn glb() -> Vec<u8> {
    let mut bytes = b"glTF\x02\0\0\0".to_vec();
    bytes.extend(20u32.to_le_bytes());
    bytes.extend(b"the rest");
    bytes
}

fn png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x02\0\0\0\x02\0".to_vec();
    bytes.extend(b"\x08\x02\0\0\0rest\0\0\0\0IEND\xaeB`\x82");
    bytes
}

fn answered(status: u16, why: Why) -> Problem {
    Problem {
        status: Some(status),
        ..Problem::from(why)
    }
}

impl Web for Meshy {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        assert_eq!(request.moves, 0);
        let body = request.body.cloned();
        assert!(!format!("{}{body:?}", request.url).contains(KEY));
        let heard = (request.url.to_owned(), body.clone());
        self.heard.lock().unwrap().push(heard);
        if let Some(file) = request.url.strip_prefix("https://assets.meshy.ai/") {
            assert!(request.key.is_none() && request.hosts == ["assets.meshy.ai"]);
            for _ in 0..4000 {
                if !self.drips.load(Ordering::SeqCst) {
                    break;
                }
                into.write_all(b"g").map_err(|_| Why::Broken)?;
                std::thread::sleep(Duration::from_millis(5));
            }
            let name = file.split('?').next().unwrap();
            let files = self.files.lock().unwrap();
            let usual = if name.ends_with(".glb") { glb() } else { png() };
            let bytes = files.get(name).cloned().unwrap_or(Ok(usual))?;
            into.write_all(&bytes).unwrap();
            return Ok(None);
        }
        let Some(Key::Bearer(key)) = request.key else {
            panic!("no key for {}", request.url);
        };
        assert_eq!((key.reveal(), request.hosts), (KEY, &["api.meshy.ai"][..]));
        let place = request
            .url
            .strip_prefix("https://api.meshy.ai/openapi/v2/")
            .unwrap();
        let answer = if body.is_some() {
            let mut slow = self.slow.lock().unwrap();
            while *slow {
                slow = self.go_on.wait(slow).unwrap();
            }
            drop(slow);
            let mut orders = self.orders.lock().unwrap();
            if orders.is_empty() {
                let task = format!("task-{}", self.orders());
                let mut tasks = self.tasks.lock().unwrap();
                tasks
                    .entry(task.clone())
                    .or_insert_with(|| Ok(working(&task, 0)));
                Ok(json!({"id": task, "status": "PENDING"}))
            } else {
                orders.remove(0)
            }
        } else if let Some(task) = place.strip_prefix("tasks/") {
            let tasks = self.tasks.lock().unwrap();
            let gone = Err(answered(404, Why::Missing));
            tasks.get(task).cloned().unwrap_or(gone)
        } else {
            assert!(place.starts_with("tasks?type="), "{place}");
            Ok(json!({"data": *self.list.lock().unwrap(), "has_more": false}))
        };
        into.write_all(answer?.to_string().as_bytes()).unwrap();
        Ok(None)
    }
}

struct Place {
    // First, so its thread is gone before the folder is.
    workshop: Option<Workshop>,
    connections: Arc<Connections>,
    store: Arc<Store>,
    meshy: Arc<Meshy>,
    clock: Arc<AtomicI64>,
    folder: tempfile::TempDir,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.meshy.be_slow(false);
        self.close();
    }
}

fn place() -> Place {
    let folder = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(folder.path()).unwrap());
    let secrets = Arc::new(MemorySecrets::default());
    let connections = Arc::new(Connections::new(store.clone(), secrets));
    let key = Secret::new(KEY.to_owned());
    connections.turn_on(Service::Meshy, Some(&key)).unwrap();
    let mut place = Place {
        workshop: None,
        connections,
        store,
        meshy: Arc::default(),
        clock: Arc::new(AtomicI64::new(MORNING)),
        folder,
    };
    place.open();
    place
}

fn owl(maker: &str, colours: bool) -> Wanted {
    Wanted::Words {
        words: "A small owl".to_owned(),
        maker: maker.to_owned(),
        colours,
    }
}

impl Place {
    fn open(&mut self) {
        let (store, connections) = (self.store.clone(), self.connections.clone());
        let clock = self.clock.clone();
        let clock = Arc::new(move || clock.load(Ordering::SeqCst) as f64);
        let web: Arc<dyn Web> = self.meshy.clone();
        let workshop = Workshop::open(store, connections, web, clock, Arc::new(|| {}));
        self.workshop = Some(workshop.unwrap());
    }

    fn close(&mut self) {
        if let Some(workshop) = self.workshop.take() {
            workshop.close();
        }
    }

    fn workshop(&self) -> &Workshop {
        self.workshop.as_ref().unwrap()
    }

    fn try_order(&self, wanted: Wanted, credits: u32) -> Result<RecordId, String> {
        let known = self.connections.meshy().unwrap();
        let order = self.workshop().order(wanted, credits, &known);
        order.map_err(|error| error.to_string())
    }

    fn order(&self) -> RecordId {
        self.try_order(owl("meshy-7.5", false), 20).unwrap()
    }

    fn get(&self, id: RecordId) -> Made {
        let all: Vec<Record<Made>> = self.store.records("made", None).unwrap();
        all.into_iter().find(|one| one.id == id).unwrap().body
    }

    fn pass(&self, seconds: i64) {
        self.clock.fetch_add(seconds, Ordering::SeqCst);
    }

    /// Waits until it's like this. An hour goes by in a second, but not before it's sent: that may
    /// not take long, and a busy computer needs a moment.
    fn until(&self, id: RecordId, ready: impl Fn(&Made) -> bool) -> Made {
        let started = Instant::now();
        loop {
            let made = self.get(id);
            if ready(&made) {
                return made;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "{made:?}");
            std::thread::sleep(Duration::from_millis(5));
            if made.state != State::Waiting {
                self.pass(10);
            }
        }
    }

    fn until_it_is(&self, id: RecordId, state: State) -> Made {
        self.until(id, |made| made.state == state)
    }
}

#[test]
fn an_order_becomes_a_file_in_the_library() {
    let place = place();
    let id = place.order();
    let made = place.until_it_is(id, State::Making);
    assert_eq!((made.credits, made.task.as_deref()), (20, Some("task-1")));
    assert_eq!(place.workshop().used().unwrap(), [20, 20]);
    place.meshy.say("task-1", Ok(working("task-1", 40)));
    place.until(id, |made| made.percent == 40);
    // It never goes back.
    place.meshy.say("task-1", Ok(working("task-1", 30)));
    let before = place.meshy.heard.lock().unwrap().len();
    place.until(id, |_| place.meshy.heard.lock().unwrap().len() > before + 1);
    assert_eq!(place.get(id).percent, 40);

    place.meshy.is_done("task-1", 18);
    let made = place.until_it_is(id, State::Ready);
    assert_eq!((made.used, made.note), (Some(18), None));
    let file = |file: Option<i64>| place.store.read_asset(AssetId(file.unwrap())).unwrap();
    assert_eq!((file(made.model), file(made.picture)), (glb(), png()));
    // Now it's known what it really cost.
    assert_eq!(place.workshop().used().unwrap(), [18, 18]);
    // The links only work for a few days, and whoever has one gets the file. So none is kept.
    let kept: Value = place.store.record("made", id).unwrap().body;
    assert!(!kept.to_string().contains("Signature"), "{kept}");

    let heard = place.meshy.heard.lock().unwrap();
    let (url, body) = &heard[0];
    assert_eq!(url, "https://api.meshy.ai/openapi/v2/text-to-3d");
    assert_eq!(body.as_ref().unwrap()["prompt"], "A small owl");
    drop(heard);
    assert_eq!(place.meshy.orders(), 1);
}

#[test]
fn a_picture_or_colours_can_be_ordered_too() {
    let place = place();
    let small = b"GIF89a".to_vec();
    assert!(place.workshop().keep_picture(small, "a.gif").is_err());
    let file = place
        .workshop()
        .keep_picture(png(), "me at home.png")
        .unwrap();
    let wanted = Wanted::Picture {
        file,
        name: "me at home.png".to_owned(),
        maker: "meshy-6-lite".to_owned(),
        colours: false,
    };
    let picture = place.try_order(wanted, 5).unwrap();
    place.meshy.is_done("task-1", 5);
    let made = place.until_it_is(picture, State::Ready);
    assert!(place.workshop().can_be_coloured(&made));

    let colours = |of: RecordId| Wanted::Colours {
        of: of.0,
        words: "Blue glaze".to_owned(),
    };
    let coloured = place.try_order(colours(picture), 10).unwrap();
    place.until_it_is(coloured, State::Making);
    place.meshy.is_done("task-2", 10);
    let made = place.until_it_is(coloured, State::Ready);
    // Only something without colours, and only while Meshy still has it.
    assert!(!place.workshop().can_be_coloured(&made));
    assert!(place.try_order(colours(coloured), 10).is_err());
    assert!(place.try_order(colours(RecordId(99)), 10).is_err());
    place.pass(3 * DAY);
    assert!(place.try_order(colours(picture), 10).is_err());

    let heard = place.meshy.heard.lock().unwrap();
    let orders: Vec<_> = heard.iter().filter(|(_, body)| body.is_some()).collect();
    let (url, body) = orders[0];
    assert_eq!(url, "https://api.meshy.ai/openapi/v2/image-to-3d");
    assert!(!body.as_ref().unwrap().to_string().contains("home"));
    let (url, body) = orders[1];
    assert_eq!(url, "https://api.meshy.ai/openapi/v2/retexture");
    assert_eq!(body.as_ref().unwrap()["input_task_id"], "task-1");
    assert_eq!(orders.len(), 2);
}

#[test]
fn only_exactly_what_was_agreed_to_is_ordered() {
    let place = place();
    let refused = |wanted: Wanted, credits: u32| place.try_order(wanted, credits).unwrap_err();
    assert!(refused(owl("meshy-7.5", false), 19).contains("isn't what it costs"));
    assert!(refused(owl("meshy-7.5", true), 20).contains("isn't what it costs"));
    assert!(refused(owl("latest", false), 20).contains("isn't what it costs"));
    let words = |words: &str| Wanted::Words {
        words: words.to_owned(),
        maker: "meshy-7.5".to_owned(),
        colours: false,
    };
    assert!(refused(words(""), 20).contains("Say what it should be"));
    assert!(refused(words(" owl"), 20).contains("Say what it should be"));
    assert!(refused(words(&"x".repeat(801)), 20).contains("up to 800 letters"));
    assert!(refused(words(&format!("owl {KEY}")), 20).contains("Your key is in that text"));

    // Settings that changed since the user looked.
    let known = place.connections.meshy().unwrap();
    let limits = Limits {
        each: Some(25),
        ..Limits::default()
    };
    place.connections.set_limits(limits).unwrap();
    let old = place.workshop().order(words("owl"), 20, &known);
    assert!(old.unwrap_err().to_string().contains("Meshy was changed"));
    assert!(refused(owl("meshy-7.5", true), 30).contains("limit for one model"));
    place.connections.turn_off(Service::Meshy).unwrap();
    assert!(refused(words("owl"), 20).contains("Meshy is off"));
    assert_eq!(place.meshy.heard.lock().unwrap().len(), 0);
}

#[test]
fn the_limits_hold() {
    let place = place();
    let limits = Limits {
        each: None,
        day: Some(45),
        month: Some(70),
    };
    place.connections.set_limits(limits).unwrap();
    let (first, second) = (place.order(), place.order());
    let refused = |credits: u32| {
        let maker = if credits == 20 {
            "meshy-7.5"
        } else {
            "meshy-6-lite"
        };
        place.try_order(owl(maker, false), credits).unwrap_err()
    };
    // 40 are ordered, and nobody knows yet what they really cost.
    assert!(refused(20).contains("limit for one day"));
    let third = place.try_order(owl("meshy-6-lite", false), 5).unwrap();
    assert!(refused(5).contains("limit for one day"));
    for (at, id) in [first, second, third].into_iter().enumerate() {
        place.until_it_is(id, State::Making);
        // One of them failed, so it cost nothing.
        let task = place.get(id).task.unwrap();
        if at == 1 {
            let mut failed = working(&task, 10);
            failed["status"] = json!("FAILED");
            failed["consumed_credits"] = json!(0);
            failed["task_error"] = json!({"message": "It isn't allowed.\u{7}"});
            place.meshy.say(&task, Ok(failed));
            let made = place.until_it_is(id, State::Failed);
            assert_eq!(
                made.note.unwrap(),
                "Meshy couldn't make it: It isn't allowed."
            );
        } else {
            place.meshy.is_done(&task, if at == 0 { 20 } else { 5 });
            place.until_it_is(id, State::Ready);
        }
    }
    // It's still the same day: the clock went on for less than that.
    place.clock.store(MORNING + 7200, Ordering::SeqCst);
    assert_eq!(place.workshop().used().unwrap(), [25, 25]);
    let fourth = place.order();
    assert!(refused(5).contains("limit for one day"));
    place.meshy.is_done("task-4", 20);
    place.until_it_is(fourth, State::Ready);

    // The next day there's a new limit, but the month is the same.
    place.clock.store(MORNING + DAY, Ordering::SeqCst);
    assert_eq!(place.workshop().used().unwrap(), [0, 45]);
    let fifth = place.order();
    assert!(refused(20).contains("limit for one month"));
    place.meshy.is_done("task-5", 20);
    place.until_it_is(fifth, State::Ready);
    place.clock.store(MORNING + 9 * DAY, Ordering::SeqCst);
    assert_eq!(place.workshop().used().unwrap(), [0, 0]);
    let sixth = place.order();
    place.meshy.is_done("task-6", 20);
    place.until_it_is(sixth, State::Ready);
}

#[test]
fn an_order_is_sent_once_whatever_happens() {
    let place = place();
    let offline = Problem {
        unsent: true,
        ..Problem::from(Why::Network)
    };
    // For these it's certain that nothing was ordered.
    let mut count = 0;
    for problem in [
        offline,
        Why::Name.into(),
        Why::Certificate.into(),
        Why::Busy.into(),
        answered(400, Why::Refused),
        answered(401, Why::Key),
        answered(402, Why::Payment),
        answered(403, Why::Denied),
        answered(404, Why::Missing),
        answered(429, Why::TooMany),
    ] {
        place.meshy.orders.lock().unwrap().push(Err(problem));
        let id = place.order();
        let made = place.until_it_is(id, State::Failed);
        assert!(
            made.note.unwrap().starts_with("Nothing was ordered."),
            "{problem:?}"
        );
        count += 1;
    }
    assert_eq!(place.workshop().used().unwrap(), [0, 0]);
    // For these it isn't.
    let odd = |answer: Value| -> Answer { Ok(answer) };
    for answer in [
        Err(Why::Late.into()),
        Err(Why::Network.into()),
        Err(Why::Broken.into()),
        Err(answered(500, Why::Down)),
        Err(answered(503, Why::Down)),
        Err(answered(409, Why::Refused)),
        odd(json!({"message": "Thanks!"})),
        odd(json!({"id": "../../x"})),
        odd(json!([])),
    ] {
        place.meshy.orders.lock().unwrap().push(answer.clone());
        let id = place.order();
        let made = place.until_it_is(id, State::Unclear);
        assert!(
            made.note.unwrap().contains("won't send it again"),
            "{answer:?}"
        );
        count += 1;
    }
    assert_eq!(place.workshop().used().unwrap(), [180, 180]);
    // However long somebody waits, nothing is sent again.
    for _ in 0..20 {
        place.pass(3600);
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(place.meshy.orders(), count);
}

#[test]
fn closing_in_the_middle_never_orders_twice() {
    let mut place = place();
    // It's closed while the order is on its way. So it waits for the answer.
    place.meshy.be_slow(true);
    let id = place.order();
    place.until_it_is(id, State::Sending);
    let meshy = place.meshy.clone();
    let later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        meshy.be_slow(false);
    });
    let started = Instant::now();
    place.close();
    assert!(started.elapsed() >= Duration::from_millis(250));
    later.join().unwrap();
    assert_eq!(place.get(id).state, State::Making);

    // The computer goes off in the middle: what's saved is that it's being sent.
    let store = &place.store;
    store
        .save(|changes| {
            let mut made: Value = changes.record("made", id)?.body;
            made["state"] = json!("sending");
            made["task"] = json!(null);
            changes.set_record("made", id, &made)
        })
        .unwrap();
    place.open();
    let made = place.get(id);
    assert_eq!(made.state, State::Unclear);
    assert!(
        made.note
            .unwrap()
            .contains("Studio was closed while it sent this")
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(place.meshy.orders(), 1);

    // One that never left is only sent if that's still soon.
    let wait = |made: &mut Value, ordered: i64| {
        made["state"] = json!("waiting");
        (made["ordered"], made["next"]) = (json!(ordered), json!(ordered));
    };
    for (ago, sent) in [(60, true), (601, false)] {
        place.close();
        let now = place.clock.load(Ordering::SeqCst);
        let save = |changes: &studio_core::Changes<'_>| {
            let mut made: Value = changes.record("made", id)?.body;
            wait(&mut made, now - ago);
            changes.set_record("made", id, &made)
        };
        place.store.save(save).unwrap();
        let before = place.meshy.orders();
        place.open();
        let state = if sent { State::Making } else { State::Failed };
        place.until_it_is(id, state);
        assert_eq!(place.meshy.orders() - before, usize::from(sent));
    }
    assert!(place.get(id).note.unwrap().contains("waited for too long"));
}

/// A download can take minutes. When Studio closes, the library has to be free soon after.
#[test]
fn closing_ends_a_download_until_next_time() {
    let mut place = place();
    let id = place.order();
    let task = place.until_it_is(id, State::Making).task.unwrap();
    place.meshy.drips.store(true, Ordering::SeqCst);
    place.meshy.is_done(&task, 20);
    let before = place.until_it_is(id, State::Fetching);
    let asked = |place: &Place| {
        let heard = place.meshy.heard.lock().unwrap();
        let files = heard.iter().filter(|(url, _)| url.contains("assets."));
        files.count()
    };
    let started = Instant::now();
    let soon = |ready: &dyn Fn() -> bool| {
        while !ready() {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    soon(&|| asked(&place) == 1);
    place.close();
    // Its thread has the connections too, for as long as it goes on.
    soon(&|| Arc::strong_count(&place.connections) == 1);
    assert_eq!(place.get(id), before);

    place.meshy.drips.store(false, Ordering::SeqCst);
    place.open();
    let made = place.until_it_is(id, State::Ready);
    assert!(made.model.is_some() && made.picture.is_some());
    assert_eq!(made.note, None);
}

#[test]
fn somebody_can_look_what_became_of_an_order() {
    let place = place();
    let lost = || {
        let mut orders = place.meshy.orders.lock().unwrap();
        orders.push(Err(Why::Late.into()));
        drop(orders);
        let id = place.order();
        place.until_it_is(id, State::Unclear);
        id
    };
    let look = |id: RecordId| {
        place.workshop().look_for(id).unwrap();
        place.until(id, |made| !made.is_looking())
    };
    let listed = |task: &str, words: &str| json!({"id": task, "created_at": MORNING * 1000, "input": {"prompt": words}});
    let first = lost();
    // Nothing like it is there.
    *place.meshy.list.lock().unwrap() = vec![listed("other", "A large owl")];
    let made = look(first);
    assert_eq!(made.state, State::Unclear);
    assert!(made.note.unwrap().contains("probably never arrived"));
    assert_eq!(place.workshop().used().unwrap(), [20, 20]);

    // It's there after all.
    place.meshy.is_done("found", 20);
    place
        .meshy
        .list
        .lock()
        .unwrap()
        .push(listed("found", "A small owl "));
    look(first);
    let made = place.until_it_is(first, State::Ready);
    assert_eq!(made.task.as_deref(), Some("found"));

    // That one is taken now, so it can't be the next one too.
    let second = lost();
    let made = look(second);
    assert!(made.note.unwrap().contains("probably never arrived"));
    let mut list = place.meshy.list.lock().unwrap();
    list.extend([listed("a", "A small owl"), listed("b", "A small owl")]);
    drop(list);
    let made = look(second);
    assert_eq!(made.state, State::Unclear);
    assert!(made.note.unwrap().contains("Several things"));
    place.workshop().never_arrived(second).unwrap();
    assert_eq!(place.get(second).state, State::Failed);
    assert_eq!(place.workshop().used().unwrap(), [20, 20]);
    // An answer that can't be understood says nothing.
    let third = lost();
    place.meshy.list.lock().unwrap().push(json!({"id": "c"}));
    assert!(look(third).note.unwrap().contains("couldn't look"));
    assert_eq!(place.meshy.orders(), 3);
}

#[test]
fn getting_the_files_is_tried_again_but_not_forever() {
    let place = place();
    let set = |name: &str, file: Result<Vec<u8>, Problem>| {
        let mut files = place.meshy.files.lock().unwrap();
        files.insert(name.to_owned(), file);
    };
    // The line is bad for a while, and there's never a picture.
    set("task-1.glb", Err(Why::Late.into()));
    set("task-1.png", Err(answered(404, Why::Missing)));
    place.meshy.is_done("task-1", 20);
    let id = place.order();
    let made = place.until(id, |made| {
        made.state == State::Fetching && made.note.is_some()
    });
    assert!(made.note.unwrap().contains("looks again in a while"));
    set("task-1.glb", Ok(glb()));
    let made = place.until_it_is(id, State::Ready);
    assert!(made.model.is_some() && made.picture.is_none() && made.note.is_none());

    let mut cut = glb();
    cut.pop();
    let bad: [(Result<Vec<u8>, Problem>, &str); 5] = [
        (
            Err(answered(403, Why::Denied)),
            "doesn't have its files any more",
        ),
        (Err(Why::TooLong.into()), "too large to import"),
        (Err(Why::Link.into()), "wasn't a model"),
        (Ok(b"<html>".to_vec()), "wasn't a model"),
        (Ok(cut), "wasn't a model"),
    ];
    for (at, (file, note)) in bad.into_iter().enumerate() {
        let task = format!("task-{}", at + 2);
        set(&format!("{task}.glb"), file);
        place.meshy.is_done(&task, 20);
        let id = place.order();
        let made = place.until_it_is(id, State::Failed);
        assert!(made.note.as_ref().unwrap().contains(note), "{made:?}");
        // It was made, so it cost something.
        assert_eq!(made.used, Some(20));
    }
    // The model isn't there, or the key would be sent somewhere.
    let mut empty = finished("task-7", 20);
    empty["output"]["model_urls"] = json!({});
    place.meshy.say("task-7", Ok(empty));
    let id = place.order();
    let made = place.until_it_is(id, State::Failed);
    assert!(made.note.unwrap().contains("there's no model"));

    let mut old = finished("task-8", 20);
    old["expires_at"] = json!((MORNING - 1) * 1000);
    place.meshy.say("task-8", Ok(old));
    let id = place.order();
    let made = place.until_it_is(id, State::Failed);
    assert!(
        made.note
            .unwrap()
            .contains("doesn't have its files any more")
    );

    // It's gone, or it never ends.
    place.meshy.say("task-9", Err(answered(404, Why::Missing)));
    let id = place.order();
    place.until_it_is(id, State::Failed);
    let id = place.order();
    place.until_it_is(id, State::Making);
    place.pass(6 * DAY);
    let made = place.until_it_is(id, State::Failed);
    assert!(made.note.unwrap().contains("It took so long"));
}

#[test]
fn a_key_stays_as_long_as_it_is_needed() {
    let place = place();
    let id = place.order();
    place.until_it_is(id, State::Making);
    let connections = &place.connections;
    let other = Secret::new("another".to_owned());
    assert!(connections.turn_on(Service::Meshy, Some(&other)).is_err());
    assert!(connections.forget_key(Service::Meshy).is_err());
    // Turning it off only means that it isn't asked for a while.
    connections.turn_off(Service::Meshy).unwrap();
    place.until(id, |made| {
        made.note
            .as_deref()
            .is_some_and(|n| n.contains("turned off"))
    });
    let before = place.meshy.heard.lock().unwrap().len();
    place.pass(DAY);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(place.meshy.heard.lock().unwrap().len(), before);
    connections.turn_on(Service::Meshy, None).unwrap();
    place.meshy.is_done("task-1", 20);
    place.until_it_is(id, State::Ready);
    connections.forget_key(Service::Meshy).unwrap();
    assert!(!connections.meshy().unwrap().has_key);
    assert!(place.folder.path().exists());
}
