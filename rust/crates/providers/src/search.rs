//! Looks for models: in what the user kept, at sites that can be asked, and with a search engine for
//! the web. Whatever comes back is only a list of pages.

use crate::{
    bookmarks::{Bookmark, bookmarks},
    connections::{Connections, Service},
    link::escaped,
    notes::{self, Notes},
    page::{Page, Site},
    web::{Key, Problem, Request, Web, Why, ask},
};
use serde_json::Value;
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};
use studio_core::{Error, RecordId, Secret};

/// The most letters in a search.
pub const MOST_LETTERS: usize = 240;
/// The most models in an answer.
pub const MOST_FOUND: usize = 30;
/// Neither service gives more at once.
const AT_ONCE: usize = 20;
const WITHIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// The user kept it.
    Kept(RecordId),
    /// The site itself found it.
    Site,
    /// A search engine for the web found it.
    Index,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub page: Page,
    pub notes: Notes,
    pub from: From,
}

/// How one way to search a site is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// There's no such way.
    Never,
    /// The user didn't turn that on.
    Off,
    Asking,
    Done {
        found: usize,
        /// Links that don't lead to a model.
        left_out: usize,
    },
    Failed(Why),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coverage {
    pub site: Site,
    pub kept: usize,
    pub own: Route,
    pub index: Route,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Results {
    pub found: Vec<Found>,
    pub coverage: Vec<Coverage>,
    /// Nothing more will come.
    pub done: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Own,
    Index,
}

/// What came from one place, best first.
struct Answer {
    way: Way,
    site: Site,
    found: Vec<Found>,
}

struct State {
    kept: Vec<Found>,
    answers: Vec<Answer>,
    coverage: Vec<Coverage>,
}

/// Goes on in the background. Dropping it stops anything new from being asked.
pub struct Search {
    state: Arc<Mutex<State>>,
}

/// Called when there's something new to show. From any thread.
pub type News = Arc<dyn Fn() + Send + Sync>;

impl State {
    fn route(&mut self, way: Way, site: Site) -> Option<&mut Route> {
        let coverage = self.coverage.iter_mut().find(|c| c.site == site)?;
        Some(match way {
            Way::Own => &mut coverage.own,
            Way::Index => &mut coverage.index,
        })
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Search {
    /// Looks at these sites, or at all of them if there are none.
    pub fn start(
        store: &studio_core::Store,
        connections: &Arc<Connections>,
        web: &Arc<dyn Web>,
        words: &str,
        sites: &[Site],
        news: &News,
    ) -> Result<Self, Error> {
        let words: String = words.trim().chars().take(MOST_LETTERS).collect();
        let sites = if sites.is_empty() {
            &Site::ALL[..]
        } else {
            sites
        };
        let kept = bookmarks(store)?.into_iter();
        let fits = |body: &Bookmark| sites.contains(&body.page.site) && body.has(&words);
        let kept = kept.filter(|kept| fits(&kept.body)).map(|kept| Found {
            page: kept.body.page,
            notes: kept.body.notes,
            from: From::Kept(kept.id),
        });
        let kept: Vec<_> = kept.take(MOST_FOUND).collect();
        let own_sites: Vec<_> = sites
            .iter()
            .copied()
            .filter(|site| *site == Site::MyMiniFactory)
            .collect();
        let is_on = |service| connections.get(service).map(|known| known.on);
        let (own, index) = (is_on(Service::MyMiniFactory)?, is_on(Service::Brave)?);
        let going = |on: bool| if on { Route::Asking } else { Route::Off };
        let coverage = sites.iter().map(|site| Coverage {
            site: *site,
            kept: kept.iter().filter(|found| found.page.site == *site).count(),
            own: if own_sites.contains(site) {
                going(own)
            } else {
                Route::Never
            },
            index: going(index),
        });
        let state = Arc::new(Mutex::new(State {
            coverage: coverage.collect(),
            kept,
            answers: Vec::new(),
        }));
        let ways = [
            (own, Service::MyMiniFactory, Way::Own, own_sites),
            (index, Service::Brave, Way::Index, sites.to_vec()),
        ];
        for (on, service, way, sites) in ways {
            if !on || sites.is_empty() {
                continue;
            }
            let still_wanted = Arc::downgrade(&state);
            let (connections, web) = (connections.clone(), web.clone());
            let (words, news) = (words.clone(), news.clone());
            // Nobody waits for these, so the window can close at once.
            thread::spawn(move || {
                let key = connections.key(service);
                // Then the library isn't in use while a service takes its time.
                drop(connections);
                thread::scope(|scope| {
                    for site in sites {
                        let (key, words, web) = (&key, &words, &*web);
                        let (still_wanted, news) = (&still_wanted, &news);
                        scope.spawn(move || {
                            let answer = match key {
                                Err(problem) => Err(*problem),
                                Ok(_) if still_wanted.strong_count() == 0 => return,
                                Ok(key) => match way {
                                    Way::Own => ask_site(web, key, words),
                                    Way::Index => ask_index(web, key, site, words),
                                },
                            };
                            let Some(state) = still_wanted.upgrade() else {
                                return;
                            };
                            let mut state = lock(&state);
                            let route = match answer {
                                Ok((found, left_out)) => {
                                    let route = Route::Done {
                                        found: found.len(),
                                        left_out,
                                    };
                                    state.answers.push(Answer { way, site, found });
                                    route
                                }
                                Err(problem) => Route::Failed(problem.why),
                            };
                            if let Some(known) = state.route(way, site) {
                                *known = route;
                            }
                            drop(state);
                            news();
                        });
                    }
                });
            });
        }
        Ok(Self { state })
    }

    /// What's known so far.
    pub fn now(&self) -> Results {
        let state = lock(&self.state);
        let mut found = state.kept.clone();
        // The best of each site comes first, whichever answered first.
        for way in [Way::Own, Way::Index] {
            for rank in 0..AT_ONCE {
                for Coverage { site, .. } in &state.coverage {
                    let answer = state
                        .answers
                        .iter()
                        .find(|answer| answer.way == way && answer.site == *site);
                    if let Some(next) = answer.and_then(|answer| answer.found.get(rank))
                        && !found.iter().any(|known| known.page.is_same(&next.page))
                    {
                        found.push(next.clone());
                    }
                }
            }
        }
        found.truncate(MOST_FOUND);
        let asking = |c: &Coverage| c.own == Route::Asking || c.index == Route::Asking;
        Results {
            found,
            done: !state.coverage.iter().any(asking),
            coverage: state.coverage.clone(),
        }
    }
}

type Pages = (Vec<Found>, usize);

fn ask_site(web: &dyn Web, key: &Secret, words: &str) -> Result<Pages, Problem> {
    const HOST: &str = "www.myminifactory.com";
    let url = format!(
        "https://{HOST}/api/v2/search?q={}&page=1&per_page={AT_ONCE}",
        escaped(words)
    );
    let (answer, _) = ask(
        web,
        &Request {
            key: Some(Key::Question("key", key)),
            within: WITHIN,
            ..Request::new(&url, &[HOST])
        },
    )?;
    let rows = answer["items"].as_array().ok_or(Why::Odd)?;
    pages(rows, Site::MyMiniFactory, From::Site, key)
}

fn ask_index(web: &dyn Web, key: &Secret, site: Site, words: &str) -> Result<Pages, Problem> {
    const HOST: &str = "api.search.brave.com";
    // Signs could mean something to the search engine. Words can't.
    let words: Vec<_> = notes::words(words).collect();
    if words.is_empty() {
        return Err(Why::NoWords.into());
    }
    let question = escaped(&format!("site:{} {}", site.host(), words.join(" ")));
    let url = format!("https://{HOST}/res/v1/web/search?q={question}&count={AT_ONCE}");
    let (answer, _) = ask(
        web,
        &Request {
            key: Some(Key::Header("X-Subscription-Token", key)),
            within: WITHIN,
            ..Request::new(&url, &[HOST])
        },
    )?;
    if answer["type"] != "search" {
        return Err(Why::Odd.into());
    }
    // It leaves this out if there's nothing.
    let Some(found) = answer.get("web") else {
        return Ok((Vec::new(), 0));
    };
    let rows = found["results"].as_array().ok_or(Why::Odd)?;
    pages(rows, site, From::Index, key)
}

/// The models among what came back. Anything else is left out.
fn pages(rows: &[Value], site: Site, from: From, key: &Secret) -> Result<Pages, Problem> {
    let mut found = Vec::new();
    let mut left_out = 0;
    for row in rows.iter().take(AT_ONCE) {
        match read(row, site, from, key) {
            Some(page) => found.push(page),
            None => left_out += 1,
        }
    }
    Ok((found, left_out))
}

fn read(row: &Value, site: Site, from: From, key: &Secret) -> Option<Found> {
    // A key in an answer would end up on the screen, or in the library.
    let text = |value: &Value| {
        let text = value.as_str()?;
        (!text.contains(key.reveal())).then(|| text.to_owned())
    };
    let page = Page::read(&text(&row["url"])?).filter(|page| page.site == site)?;
    let notes = match from {
        From::Site => {
            let public = matches!(&row["visibility"], Value::Null)
                || row["visibility"] == 2
                || row["visibility"] == "2";
            if !public || row["id"].as_u64()?.to_string() != page.id {
                return None;
            }
            let designer = &row["designer"];
            let named = |key: &str| text(&designer[key]).filter(|name| !name.is_empty());
            let licence = text(&row["license"]).filter(|licence| !licence.trim().is_empty());
            Notes {
                title: text(&row["name"]),
                creator: named("name").or_else(|| named("username")),
                evidence: licence.is_some().then(|| page.url().to_owned()),
                licence,
            }
        }
        _ => Notes {
            title: text(&row["title"]),
            ..Notes::default()
        },
    };
    Some(Found {
        notes: notes.cleaned(),
        page,
        from,
    })
}
