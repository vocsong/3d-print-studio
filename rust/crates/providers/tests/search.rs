//! Searching, with services that are made up. Nothing here goes over the network.

use serde_json::{Value, json};
use std::{
    io::Write,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use studio_core::{MemorySecrets, Secret, SecretError, Secrets, Store};
use studio_providers::{
    Connection, Connections, Notes, Page, Search, Service, Site,
    bookmarks::add_bookmark,
    search::{From, News, Results, Route},
    web::{Key, Problem, Request, Web, Why},
};

const KEY: &str = "a-made-up-key";

/// Answers by what's in the link, and remembers what it was asked.
#[derive(Default)]
struct Services {
    answers: Mutex<Vec<(&'static str, Result<Value, Why>)>>,
    asked: Mutex<Vec<String>>,
    /// Answers wait until this many questions may go on.
    open: Mutex<Option<usize>>,
    more: Condvar,
}

impl Services {
    fn answer(&self, link: &'static str, answer: Result<Value, Why>) {
        self.answers.lock().unwrap().push((link, answer));
    }

    fn let_through(&self, many: usize) {
        *self.open.lock().unwrap() = Some(many);
        self.more.notify_all();
    }
}

impl Web for Services {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        assert!(request.body.is_none() && request.moves == 0);
        assert!(request.within <= Duration::from_secs(5));
        let key = match request.key {
            Some(Key::Header("X-Subscription-Token", key) | Key::Question("key", key)) => key,
            _ => panic!("no key"),
        };
        assert_eq!(key.reveal(), KEY);
        assert!(!request.url.contains(KEY));
        assert!(
            request
                .url
                .starts_with(&format!("https://{}/", request.hosts[0]))
        );
        self.asked.lock().unwrap().push(request.url.to_owned());
        let mut open = self.open.lock().unwrap();
        while *open == Some(0) {
            open = self.more.wait(open).unwrap();
        }
        if let Some(open) = &mut *open {
            *open -= 1;
        }
        drop(open);
        let answers = self.answers.lock().unwrap();
        let known = answers.iter().find(|(link, _)| request.url.contains(link));
        match known.map(|(_, answer)| answer) {
            Some(Ok(answer)) => {
                into.write_all(answer.to_string().as_bytes()).unwrap();
                Ok(None)
            }
            Some(Err(why)) => Err((*why).into()),
            None => Err(Why::Missing.into()),
        }
    }
}

struct Place {
    store: Arc<Store>,
    secrets: Arc<MemorySecrets>,
    connections: Arc<Connections>,
    services: Arc<Services>,
    news: Arc<AtomicUsize>,
    _folder: tempfile::TempDir,
}

fn place() -> Place {
    let folder = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(folder.path()).unwrap());
    let secrets = Arc::new(MemorySecrets::default());
    let connections = Connections::new(store.clone(), secrets.clone());
    Place {
        store,
        secrets,
        connections: Arc::new(connections),
        services: Arc::default(),
        news: Arc::default(),
        _folder: folder,
    }
}

impl Place {
    fn turn_on(&self, service: Service) {
        let key = Secret::new(KEY.to_owned());
        self.connections.turn_on(service, Some(&key)).unwrap();
    }

    fn start(&self, words: &str, sites: &[Site]) -> Search {
        let web: Arc<dyn Web> = self.services.clone();
        let count = self.news.clone();
        let news: News = Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        Search::start(&self.store, &self.connections, &web, words, sites, &news).unwrap()
    }

    fn search(&self, words: &str, sites: &[Site]) -> Results {
        until(&self.start(words, sites), |results| results.done)
    }
}

fn until(search: &Search, ready: impl Fn(&Results) -> bool) -> Results {
    let started = Instant::now();
    loop {
        let results = search.now();
        if ready(&results) {
            return results;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{results:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn titles(results: &Results) -> Vec<&str> {
    let titles = results
        .found
        .iter()
        .map(|found| found.notes.title.as_deref());
    titles.map(|title| title.unwrap_or("-")).collect()
}

fn hits(rows: &[(&str, &str)]) -> Result<Value, Why> {
    let rows = rows
        .iter()
        .map(|(url, title)| json!({"url": url, "title": title}));
    let rows: Vec<_> = rows.collect();
    Ok(json!({"type": "search", "web": {"results": rows}}))
}

#[test]
fn a_service_is_off_until_it_has_a_key() {
    let place = place();
    let connections = &place.connections;
    let get = |service| connections.get(service).unwrap();
    let known = |on, has_key| Connection { on, has_key };
    let secret = |text: &str| Secret::new(text.to_owned());
    for service in Service::SEARCH {
        assert_eq!(get(service), known(false, false));
        assert!(connections.turn_on(service, None).is_err());
    }
    for bad in ["", "two words", "ends\n", "ä", &"x".repeat(1025)] {
        assert!(
            connections
                .turn_on(Service::Brave, Some(&secret(bad)))
                .is_err()
        );
    }
    assert_eq!(get(Service::Brave), known(false, false));

    place.turn_on(Service::Brave);
    assert_eq!(get(Service::Brave), known(true, true));
    assert_eq!(get(Service::MyMiniFactory), known(false, false));
    connections.turn_off(Service::Brave).unwrap();
    assert_eq!(get(Service::Brave), known(false, true));
    connections.turn_on(Service::Brave, None).unwrap();
    assert_eq!(get(Service::Brave), known(true, true));

    // The library only has the key's name.
    let name = || {
        let saved: Value = place.store.setting("connection.brave").unwrap().unwrap();
        assert!(!saved.to_string().contains(KEY));
        saved["key"].as_str().map(str::to_owned)
    };
    let kept = |name: &str| place.secrets.get(name).unwrap().is_some();
    let first = name().unwrap();
    assert!(kept(&first));
    connections
        .turn_on(Service::Brave, Some(&secret("new")))
        .unwrap();
    let second = name().unwrap();
    assert!(!kept(&first) && kept(&second));
    connections.forget_key(Service::Brave).unwrap();
    assert_eq!((name(), get(Service::Brave)), (None, known(false, false)));
    assert!(!kept(&second));
}

/// A password store that's locked.
struct Locked;

impl Secrets for Locked {
    fn set(&self, _: &str, _: &Secret) -> Result<(), SecretError> {
        Err(SecretError::NoAccess)
    }

    fn get(&self, _: &str) -> Result<Option<Secret>, SecretError> {
        Err(SecretError::NoAccess)
    }

    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Err(SecretError::NoAccess)
    }
}

#[test]
fn a_key_that_cannot_be_kept_changes_nothing() {
    let mut place = place();
    let locked = Connections::new(place.store.clone(), Arc::new(Locked));
    let key = Secret::new(KEY.to_owned());
    let refused = locked.turn_on(Service::Brave, Some(&key)).unwrap_err();
    assert!(refused.to_string().contains("locked"), "{refused}");
    assert!(!locked.get(Service::Brave).unwrap().on);

    // A key that's there but can't be read is no reason to ask without one.
    place.turn_on(Service::Brave);
    place.connections = Arc::new(locked);
    let results = place.search("clip", &[Site::Printables]);
    assert_eq!(results.coverage[0].index, Route::Failed(Why::NoKey));
    assert!(place.services.asked.lock().unwrap().is_empty());
}

#[test]
fn nothing_is_asked_until_the_user_wants_that() {
    let place = place();
    let page = Page::read("https://makerworld.com/en/models/1").unwrap();
    let notes = Notes {
        title: Some("Cable Clip".to_owned()),
        ..Notes::default()
    };
    place
        .store
        .save(|c| add_bookmark(c, &page, &notes))
        .unwrap();
    let results = place.search("  cable clip ", &[]);
    assert!(results.done);
    assert_eq!(titles(&results), ["Cable Clip"]);
    assert_eq!(results.coverage.len(), 6);
    for coverage in &results.coverage {
        assert_eq!(coverage.index, Route::Off);
        let own = coverage.site == Site::MyMiniFactory;
        assert_eq!(coverage.own, if own { Route::Off } else { Route::Never });
        assert_eq!(
            coverage.kept,
            usize::from(coverage.site == Site::MakerWorld)
        );
    }
    assert!(place.search("cable clip", &[Site::Thangs]).found.is_empty());
    assert!(place.search("lid", &[]).found.is_empty());
    // Any part of what's kept counts, such as the link, and the words can be in any order.
    assert_eq!(place.search("MAKERWORLD.com/en", &[]).found.len(), 1);
    assert_eq!(place.search("clip, cab", &[]).found.len(), 1);
    assert!(place.search("- (", &[]).found.is_empty());
    assert!(place.services.asked.lock().unwrap().is_empty());
}

#[test]
fn what_was_found_comes_in_a_fixed_order() {
    let place = place();
    place.turn_on(Service::Brave);
    place.turn_on(Service::MyMiniFactory);
    let page = Page::read("https://www.printables.com/model/2").unwrap();
    let kept = Notes {
        title: Some("Small clip on site".to_owned()),
        ..Notes::default()
    };
    place.store.save(|c| add_bookmark(c, &page, &kept)).unwrap();
    let dragon = "https://www.myminifactory.com/object/3d-print-clip-5";
    place.services.answer(
        "myminifactory.com/api",
        Ok(json!({"items": [
            {"id": 5, "url": dragon, "name": "Own 1", "license": "BY", "designer": {"username": "ann"}},
            {"id": 6, "url": dragon, "name": "Another number"},
            {"id": 7, "url": "https://www.myminifactory.com/object/3d-print-7", "name": "Hidden", "visibility": 0},
            {"id": 8, "url": "https://www.myminifactory.com/object/3d-print-8", "name": "Own 2", "visibility": "2",
             "designer": {"name": "Bob", "username": "b"}},
            "odd"
        ]})),
    );
    place.services.answer(
        "site%3Aprintables.com",
        hits(&[
            ("https://www.printables.com/model/1-a", "P 1"),
            ("https://www.printables.com/de/model/2-kept", "P 2"),
            ("https://www.printables.com/social/1", "Not a model"),
            ("https://makerworld.com/en/models/9", "Another site"),
            (
                "https://www.printables.com/model/3",
                "P 3 https://example.org",
            ),
        ]),
    );
    place.services.answer(
        "site%3Amyminifactory.com",
        hits(&[
            (dragon, "Again"),
            ("https://www.myminifactory.com/object/3d-print-9", "M 9"),
        ]),
    );
    place
        .services
        .answer("site%3Amakerworld.com", Err(Why::TooMany));
    place
        .services
        .answer("site%3Athangs.com", Ok(json!({"type": "search"})));
    place
        .services
        .answer("site%3Acults3d.com", Ok(json!({"type": "news"})));

    let results = place.search("clip (small) site:print", &[]);
    assert_eq!(
        titles(&results),
        ["Small clip on site", "Own 1", "Own 2", "P 1", "M 9", "P 3"]
    );
    let from: Vec<_> = results.found.iter().map(|found| found.from).collect();
    assert!(matches!(from[0], From::Kept(_)));
    assert_eq!(
        from[1..],
        [
            From::Site,
            From::Site,
            From::Index,
            From::Index,
            From::Index
        ]
    );
    let own = &results.found[1];
    assert_eq!(own.notes.creator.as_deref(), Some("ann"));
    assert_eq!(own.notes.licence.as_deref(), Some("BY"));
    assert_eq!(own.notes.evidence.as_deref(), Some(dragon));
    assert_eq!(results.found[2].notes.creator.as_deref(), Some("Bob"));
    assert_eq!(results.found[3].notes.licence, None);

    let route = |site| {
        let of = results.coverage.iter().find(|of| of.site == site).unwrap();
        (of.own, of.index)
    };
    let done = |found, left_out| Route::Done { found, left_out };
    assert_eq!(route(Site::MyMiniFactory), (done(2, 3), done(2, 0)));
    assert_eq!(route(Site::Printables), (Route::Never, done(3, 2)));
    assert_eq!(route(Site::MakerWorld).1, Route::Failed(Why::TooMany));
    assert_eq!(route(Site::Thangs).1, done(0, 0));
    assert_eq!(route(Site::Cults3d).1, Route::Failed(Why::Odd));
    assert_eq!(route(Site::Thingiverse).1, Route::Failed(Why::Missing));

    let asked = place.services.asked.lock().unwrap();
    assert_eq!(asked.len(), 7);
    // Only words go to the search engine, so nobody can turn it into something else.
    let brave = asked.iter().filter(|url| url.contains("brave"));
    for url in brave {
        assert!(url.contains("%20clip%20small%20site%20print&"), "{url}");
    }
    let own = asked.iter().find(|url| url.contains("/api/v2/")).unwrap();
    assert!(
        own.contains("q=clip%20%28small%29%20site%3Aprint&"),
        "{own}"
    );
}

#[test]
fn answers_show_as_they_come() {
    let place = place();
    place.turn_on(Service::Brave);
    place.services.let_through(1);
    for (site, link) in [
        (
            "site%3Aprintables.com",
            "https://www.printables.com/model/1",
        ),
        (
            "site%3Athangs.com",
            "https://thangs.com/designer/a/3d-model/b-1",
        ),
    ] {
        place.services.answer(site, hits(&[(link, "One")]));
    }
    let sites = [Site::Printables, Site::Thangs];
    let search = place.start("one", &sites);
    let first = until(&search, |results| results.found.len() == 1);
    assert!(!first.done);
    let asking = first.coverage.iter().filter(|c| c.index == Route::Asking);
    assert_eq!(asking.count(), 1);
    assert_eq!(place.news.load(Ordering::SeqCst), 1);
    place.services.let_through(1);
    let all = until(&search, |results| results.done);
    let found: Vec<_> = all.found.iter().map(|found| found.page.site).collect();
    assert_eq!(found, sites);

    // Whoever starts another search doesn't hear from this one any more.
    place.services.let_through(0);
    let before = place.news.load(Ordering::SeqCst);
    drop(place.start("two", &sites));
    place.services.let_through(9);
    while Arc::strong_count(&place.connections) > 1 {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(place.news.load(Ordering::SeqCst), before);
}

#[test]
fn a_key_never_comes_back() {
    let place = place();
    place.turn_on(Service::Brave);
    place.services.answer(
        "brave",
        hits(&[
            (
                "https://www.printables.com/model/1",
                &format!("Your key is {KEY}"),
            ),
            (
                &format!("https://www.printables.com/model/2?key={KEY}"),
                "Two",
            ),
            ("https://www.printables.com/model/3", "Three"),
        ]),
    );
    let results = place.search("one", &[Site::Printables]);
    assert_eq!(titles(&results), ["-", "Three"]);
    assert!(!format!("{results:?}").contains(KEY));
    let none = place.search("(((", &[Site::Printables]);
    assert_eq!(none.coverage[0].index, Route::Failed(Why::NoWords));
}
