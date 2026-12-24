//! Models that are made for the user, for credits. Everything here follows from one rule: an order
//! costs money, so it's sent once, and never again by itself. Studio notes that it's about to send
//! one before it does. If it isn't clear afterwards what became of it, somebody has to look.

use crate::{
    connections::{self, Connections, Limits, MeshyConnection, Service},
    meshy::{self, FileKind, Listed, MOST_WORDS, Picture, Stage, Wanted},
    web::{Problem, Web, Why},
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use studio_core::{AssetId, Changes, Error, Record, RecordId, Secret, Store};

const MADE: &str = "made";
/// What files from Meshy are called in the library.
pub const GENERATED: &str = "generated";
/// What pictures that were sent there are called.
pub const WISH: &str = "wish-picture";
/// How long an order may wait until it's sent. After that the user may have changed their mind.
const FRESH: i64 = 600;
const DAY: i64 = 86_400;
/// How long Meshy keeps what it made.
const KEPT: i64 = 3 * DAY;
/// How long an order can take to be sent.
const SENDING: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The user agreed, and it's about to be sent.
    Waiting,
    Sending,
    /// Meshy is working on it.
    Making,
    /// It's done, and its files are on their way.
    Fetching,
    /// It's in the library.
    Ready,
    Failed,
    /// It may have arrived or not.
    Unclear,
}

impl State {
    /// Whether something still happens by itself.
    pub fn goes_on(self) -> bool {
        matches!(
            self,
            Self::Waiting | Self::Sending | Self::Making | Self::Fetching
        )
    }
}

/// Something that was ordered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Made {
    pub wanted: Wanted,
    pub state: State,
    /// What the user agreed to pay.
    pub credits: u32,
    /// What it cost, once Meshy says so.
    pub used: Option<u32>,
    /// Counts against the limits as long as that isn't known.
    reserved: u32,
    /// What Meshy calls it.
    pub task: Option<String>,
    pub percent: u8,
    /// In seconds since 1970, like the others.
    pub ordered: i64,
    finished: Option<i64>,
    /// The key it was ordered with, and the settings that the user agreed to.
    key: String,
    version: String,
    /// What the user should know.
    pub note: Option<String>,
    /// The files, in the library.
    pub model: Option<i64>,
    pub picture: Option<i64>,
    failures: u32,
    /// Not before then.
    next: i64,
    /// The user wants to know whether it arrived.
    looking: bool,
}

impl Made {
    /// Whether it can still get colours.
    pub fn can_be_coloured(&self, now: i64) -> bool {
        let since = self.finished.unwrap_or(self.ordered);
        self.state == State::Ready
            && self.task.is_some()
            && !self.wanted.is_coloured()
            && now < since + KEPT
    }

    /// Whether the user asked about it and there's no answer yet.
    pub fn is_looking(&self) -> bool {
        self.looking
    }

    fn fail(&mut self, note: impl Into<String>) {
        (self.state, self.note) = (State::Failed, Some(note.into()));
    }

    /// It was never sent, so it can't cost anything.
    fn fail_unsent(&mut self, note: impl Into<String>) {
        self.reserved = 0;
        self.fail(note);
    }
}

/// Whether something that's going on needs the key that's there now.
pub(crate) fn needs_key(store: &Store) -> Result<bool, Error> {
    let all: Vec<Record<Made>> = store.records(MADE, None)?;
    Ok(all.iter().any(|one| one.body.state.goes_on()))
}

/// For a library that comes from a backup. What was going on then may have ended long ago, so
/// nothing is sent, and Meshy is off until the user turns it on again.
pub fn stop_all(changes: &Changes<'_>) -> Result<(), Error> {
    let all: Vec<Record<Made>> = changes.records(MADE, None)?;
    for mut one in all {
        let made = &mut one.body;
        match made.state {
            State::Waiting => made.fail_unsent("It wasn't sent before this backup was made."),
            State::Sending => {
                made.state = State::Unclear;
                let note = "It was being sent when this backup was made, so it isn't clear whether \
                            Meshy got it. Studio won't send it again.";
                made.note = Some(note.to_owned());
            }
            State::Making | State::Fetching => made.fail(
                "It was being made when this backup was made. Look on Meshy's website what became \
                 of it.",
            ),
            State::Ready | State::Failed | State::Unclear => continue,
        }
        changes.set_record(MADE, one.id, &one.body)?;
    }
    connections::disconnect(changes, Service::Meshy)
}

/// Called when there's something new to show. From any thread.
pub type News = Arc<dyn Fn() + Send + Sync>;
/// Seconds since 1970.
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

struct Shared {
    store: Arc<Store>,
    connections: Arc<Connections>,
    web: Arc<dyn Web>,
    clock: Clock,
    news: News,
    changes: AtomicU64,
    now: Mutex<Now>,
    /// Something in `now` changed.
    turn: Condvar,
}

#[derive(Default)]
struct Now {
    closing: bool,
    /// It asks about something, which costs nothing and can be done again.
    asking: bool,
    /// There may be something new to do.
    awake: bool,
    /// The thread is gone.
    ended: bool,
}

pub struct Workshop {
    shared: Arc<Shared>,
}

fn refuse(text: &str) -> Error {
    Error::Job(text.to_owned())
}

/// The first second of this day and of this month, UTC.
fn since(now: i64) -> [i64; 2] {
    let day = now.div_euclid(DAY);
    // Counts years from March, so a leap day comes last.
    let days = day + 719_468;
    let of_era = days.rem_euclid(146_097);
    let years = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * years + years / 4 - years / 100);
    let month = (5 * of_year + 2) / 153;
    let of_month = of_year - (153 * month + 2) / 5;
    [day * DAY, (day - of_month) * DAY]
}

/// Whether this much more is within the limits.
fn check_limits(
    all: &[Record<Made>],
    limits: &Limits,
    credits: u32,
    now: i64,
    but: Option<RecordId>,
) -> Result<(), Error> {
    if limits.each.is_some_and(|most| credits > most) {
        return Err(refuse(
            "That's more than your limit for one model. You can change it under Settings.",
        ));
    }
    let [day, month] = since(now);
    let used = |since: i64| {
        let those = all
            .iter()
            .filter(|one| one.body.ordered >= since && Some(one.id) != but);
        let used = those.map(|one| one.body.reserved.max(one.body.used.unwrap_or(0)));
        used.map(u64::from).sum::<u64>()
    };
    for (most, since, what) in [(limits.day, day, "day"), (limits.month, month, "month")] {
        if most.is_some_and(|most| used(since) + u64::from(credits) > u64::from(most)) {
            return Err(refuse(&format!(
                "That's more than your limit for one {what}. You can change it under Settings."
            )));
        }
    }
    Ok(())
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seconds(&self) -> i64 {
        (self.clock)() as i64
    }

    fn tell(&self) {
        self.changes.fetch_add(1, Ordering::AcqRel);
        (self.news)();
    }

    fn all(&self) -> Result<Vec<Record<Made>>, Error> {
        self.store.records(MADE, None)
    }

    /// Changes one, if it's still in this state.
    fn set(
        &self,
        id: RecordId,
        state: State,
        change: impl FnOnce(&mut Made, &Changes<'_>) -> Result<(), Error>,
    ) -> Result<Option<Made>, Error> {
        let made = self.store.save(|changes| {
            let mut made = changes.record::<Made>(MADE, id)?.body;
            if made.state != state {
                return Ok(None);
            }
            change(&mut made, changes)?;
            changes.set_record(MADE, id, &made)?;
            Ok(Some(made))
        })?;
        self.tell();
        Ok(made)
    }

    fn wake(&self) {
        self.lock().awake = true;
        self.turn.notify_all();
    }

    fn run(&self) {
        self.work();
        self.lock().ended = true;
        self.turn.notify_all();
    }

    fn work(&self) {
        /// A clock that was changed doesn't keep anybody waiting for long.
        const PAUSE: Duration = Duration::from_millis(200);
        loop {
            let next = self.next();
            let mut now = self.lock();
            if now.closing {
                return;
            }
            let Some((id, at)) = next else {
                if !now.awake {
                    // Until somebody orders something.
                    now = self.turn.wait(now).unwrap_or_else(PoisonError::into_inner);
                }
                now.awake = false;
                continue;
            };
            if at > self.seconds() {
                if !now.awake {
                    let woken = self.turn.wait_timeout(now, PAUSE);
                    now = woken.unwrap_or_else(PoisonError::into_inner).0;
                }
                now.awake = false;
                continue;
            }
            drop(now);
            // If the library can't be written, the next try is a little later.
            if self.step(id).is_err() {
                thread::sleep(Duration::from_millis(500));
            }
        }
    }

    /// What to do next, and when.
    fn next(&self) -> Option<(RecordId, i64)> {
        let all = self.all().ok()?.into_iter();
        let open = all.filter(|one| one.body.looking || one.body.state.goes_on());
        let next = open.min_by_key(|one| (one.body.next, one.id))?;
        Some((next.id, next.body.next))
    }

    fn step(&self, id: RecordId) -> Result<(), Error> {
        let made = self.store.record::<Made>(MADE, id)?.body;
        match made.state {
            State::Waiting => self.send(id, &made),
            // Nothing else sends, so the answer came but couldn't be saved.
            State::Sending => {
                self.set(id, State::Sending, |made, _| {
                    made.state = State::Unclear;
                    let note =
                        "Studio couldn't save what Meshy answered. It won't send this again.";
                    made.note = Some(note.to_owned());
                    Ok(())
                })?;
                Ok(())
            }
            State::Making | State::Fetching => self.asking(|| self.follow(id, &made)),
            State::Unclear if made.looking => self.asking(|| self.look_for(id, &made)),
            State::Unclear | State::Ready | State::Failed => Ok(()),
        }
    }

    /// Does something that nobody has to wait for when Studio closes.
    fn asking<T>(&self, ask: impl FnOnce() -> T) -> T {
        self.lock().asking = true;
        self.turn.notify_all();
        let answer = ask();
        self.lock().asking = false;
        answer
    }

    /// The key that this was ordered with, if it's still there and may be used.
    fn key(&self, made: &Made) -> Result<Secret, Problem> {
        let known = self.connections.meshy().map_err(|_| Why::NoKey)?;
        if known.key.as_ref() != Some(&made.key) {
            return Err(Why::NoKey.into());
        }
        self.connections.key(Service::Meshy)
    }

    /// Everything that's sent with an order, or why it can't be.
    fn body(&self, made: &Made, key: &Secret) -> Result<serde_json::Value, String> {
        let picture = match &made.wanted {
            Wanted::Picture { file, .. } => {
                let bytes = self.store.read_asset(AssetId(*file));
                let picture = Picture::read(bytes.map_err(|error| error.to_string())?);
                Some(picture.ok_or("The picture can't be used.")?)
            }
            _ => None,
        };
        let task = match &made.wanted {
            Wanted::Colours { of, .. } => {
                let one = self.store.record::<Made>(MADE, RecordId(*of));
                let one = one.map_err(|error| error.to_string())?.body;
                if !one.can_be_coloured(self.seconds()) || one.key != made.key {
                    return Err("Meshy doesn't have the model any more.".to_owned());
                }
                one.task
            }
            _ => None,
        };
        let body = made.wanted.body(picture.as_ref(), task.as_deref());
        let body = body.ok_or("That can't be ordered any more.")?;
        if made
            .wanted
            .words()
            .is_some_and(|words| words.contains(key.reveal()))
        {
            return Err("Your key is in that text, so nothing was sent.".to_owned());
        }
        Ok(body)
    }

    /// The only place that ever sends an order.
    fn send(&self, id: RecordId, made: &Made) -> Result<(), Error> {
        let ready = self
            .key(made)
            .map_err(|problem| problem.to_string())
            .and_then(|key| Ok((self.body(made, &key)?, key)));
        let (body, key) = match ready {
            Ok(ready) => ready,
            Err(note) => {
                self.set(id, State::Waiting, |made, _| {
                    made.fail_unsent(note);
                    Ok(())
                })?;
                return Ok(());
            }
        };
        if self.lock().closing {
            // It's sent next time, if that's soon.
            return Ok(());
        }
        let (known, now) = (self.connections.meshy()?, self.seconds());
        // From here on it counts as sent. Only an answer can change that.
        let made = self.set(id, State::Waiting, |made, changes| {
            let fresh = now < made.ordered + FRESH && now / DAY == made.ordered / DAY;
            if !fresh {
                made.fail_unsent("It waited for too long, so it wasn't sent. Order it again.");
            } else if !known.on || known.version != made.version {
                made.fail_unsent("Meshy was changed under Settings, so it wasn't sent.");
            } else {
                let all: Vec<Record<Made>> = changes.records(MADE, None)?;
                match check_limits(&all, &known.limits, made.credits, now, Some(id)) {
                    Err(error) => made.fail_unsent(error.to_string()),
                    Ok(()) => made.state = State::Sending,
                }
            }
            Ok(())
        })?;
        let Some(made) = made.filter(|made| made.state == State::Sending) else {
            return Ok(());
        };
        let answer = meshy::order(&*self.web, &key, &made.wanted, &body);
        let seconds = self.seconds();
        self.set(id, State::Sending, |made, _| {
            match answer {
                Ok(task) => {
                    (made.state, made.task) = (State::Making, Some(task));
                    made.next = seconds + 3;
                }
                Err(problem) => {
                    // These say that there's no such task, and so does a question that never left.
                    let refused = matches!(problem.status, Some(400..=404 | 429));
                    if problem.unsent || refused {
                        made.fail_unsent(format!("Nothing was ordered. {problem}"));
                    } else {
                        made.state = State::Unclear;
                        made.note = Some(format!(
                            "It isn't clear whether Meshy got this. {problem} Studio won't send it \
                             again."
                        ));
                    }
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Looks how it's going, and gets the files once they're there.
    fn follow(&self, id: RecordId, made: &Made) -> Result<(), Error> {
        let now = self.seconds();
        let Some(task) = made.task.clone().filter(|_| now < made.ordered + 2 * KEPT) else {
            self.set(id, made.state, |made, _| {
                made.fail("It took so long that Meshy doesn't have it any more.");
                Ok(())
            })?;
            return Ok(());
        };
        let looked = self.key(made).and_then(|key| {
            let task = meshy::look(&*self.web, &key, &task)?;
            // The key would go wherever such a link leads.
            let links = [&task.model, &task.picture];
            let safe = |link: &String| !link.contains(key.reveal());
            let safe = links.into_iter().flatten().all(safe);
            if safe { Ok(task) } else { Err(Why::Odd.into()) }
        });
        let task = match looked {
            Ok(task) => task,
            Err(problem) if problem.status == Some(404) => {
                self.set(id, made.state, |made, _| {
                    made.fail("Meshy doesn't have it any more.");
                    Ok(())
                })?;
                return Ok(());
            }
            Err(problem) => return self.later(id, made.state, problem),
        };
        let used = task.credits.or(made.used);
        match task.stage {
            Stage::Failed => {
                let reason = task.reason.as_deref().unwrap_or_default();
                let reason: String = reason.chars().filter(|c| !c.is_control()).collect();
                let reason: String = reason.trim().chars().take(300).collect();
                self.set(id, made.state, |made, _| {
                    // If it says what that cost, that's what counts.
                    (made.used, made.reserved) = (used, used.map_or(made.reserved, |_| 0));
                    made.fail(if reason.is_empty() {
                        "Meshy couldn't make it.".to_owned()
                    } else {
                        format!("Meshy couldn't make it: {reason}")
                    });
                    Ok(())
                })?;
                Ok(())
            }
            Stage::Working => {
                self.set(id, made.state, |made, _| {
                    (made.used, made.failures, made.note) = (used, 0, None);
                    made.percent = made.percent.max(task.percent);
                    made.next = now + i64::from(task.wait.unwrap_or(0)).clamp(5, 300);
                    Ok(())
                })?;
                Ok(())
            }
            Stage::Done => {
                let made = self.set(id, made.state, |made, _| {
                    (made.state, made.percent, made.used) = (State::Fetching, 100, used);
                    made.finished = made.finished.or(task.finished).or(Some(now));
                    Ok(())
                })?;
                made.map_or(Ok(()), |made| self.fetch(id, &made, &task))
            }
        }
    }

    /// Gets the model, and its picture if there's one.
    fn fetch(&self, id: RecordId, made: &Made, task: &meshy::Task) -> Result<(), Error> {
        let fail = |note: &str| {
            let note = note.to_owned();
            self.set(id, State::Fetching, |made, _| {
                made.fail(note);
                Ok(())
            })?;
            Ok(())
        };
        if task
            .expires
            .is_some_and(|expires| expires <= self.seconds())
        {
            return fail("Meshy doesn't have its files any more.");
        }
        let mut made = made.clone();
        // It can take minutes, and the library stays open until the end.
        let wanted = || !self.lock().closing;
        if made.model.is_none() {
            let Some(link) = &task.model else {
                return fail("Meshy says that it's done, but there's no model.");
            };
            let bytes = match meshy::fetch(&*self.web, link, FileKind::Model, &wanted) {
                Ok(bytes) => bytes,
                // It goes on next time.
                Err(_) if !wanted() => return Ok(()),
                Err(problem) => match (problem.why, problem.status) {
                    (_, Some(403 | 404 | 410)) => {
                        return fail("Meshy doesn't have its files any more.");
                    }
                    (Why::TooLong, _) => return fail("The model is too large to import."),
                    (Why::Odd | Why::Link | Why::Moved | Why::Address, _) => {
                        return fail("What came wasn't a model that Studio can keep.");
                    }
                    _ => return self.later(id, State::Fetching, problem),
                },
            };
            let staged = self.store.stage(&mut &bytes[..], "meshy.glb", GENERATED)?;
            let kept = self.set(id, State::Fetching, |made, changes| {
                made.model = Some(changes.add_asset(&staged)?.0);
                Ok(())
            })?;
            let Some(kept) = kept else { return Ok(()) };
            made = kept;
        }
        // It's only nice to have, so it doesn't matter if this doesn't work.
        let picture = task.picture.as_ref().filter(|_| made.picture.is_none());
        let picture = picture.and_then(|link| {
            let bytes = meshy::fetch(&*self.web, link, FileKind::Picture, &wanted).ok()?;
            self.store
                .stage(&mut &bytes[..], "meshy.png", GENERATED)
                .ok()
        });
        if picture.is_none() && !wanted() {
            return Ok(());
        }
        self.set(id, State::Fetching, |made, changes| {
            if let Some(staged) = &picture {
                made.picture = Some(changes.add_asset(staged)?.0);
            }
            (made.state, made.note, made.failures) = (State::Ready, None, 0);
            if made.used.is_some() {
                made.reserved = 0;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Tries again after a while. Looking costs nothing.
    fn later(&self, id: RecordId, state: State, problem: Problem) -> Result<(), Error> {
        let now = self.seconds();
        self.set(id, state, |made, _| {
            made.failures += 1;
            let wait = (5 << made.failures.min(6)).min(300);
            made.next = now + i64::from(problem.wait.unwrap_or(0)).clamp(wait, 3600);
            made.note = Some(format!("{problem} Studio looks again in a while."));
            Ok(())
        })?;
        Ok(())
    }

    /// Looks in the user's account whether an order arrived.
    fn look_for(&self, id: RecordId, made: &Made) -> Result<(), Error> {
        /// Clocks can be a little off, and an order takes a while to arrive.
        const BEFORE: i64 = 300;
        const AFTER: i64 = 900;
        let known: Vec<_> = self
            .all()?
            .into_iter()
            .filter_map(|one| one.body.task)
            .collect();
        let found = self
            .key(made)
            .and_then(|key| meshy::recent(&*self.web, &key, &made.wanted));
        let same = |listed: &Listed| match made.wanted.words() {
            // Nobody else would have written the same.
            Some(words) => listed.words.as_deref().map(str::trim) == Some(words),
            None => {
                let around = made.ordered - BEFORE..made.ordered + FRESH + AFTER;
                around.contains(&listed.since)
            }
        };
        let found = found.map(|all| {
            let new = all
                .into_iter()
                .filter(|one| !known.contains(&one.task) && same(one));
            new.map(|one| one.task).collect::<Vec<_>>()
        });
        let now = self.seconds();
        self.set(id, State::Unclear, |made, _| {
            made.looking = false;
            match found {
                Err(problem) => {
                    made.note = Some(format!("Studio couldn't look. {problem}"));
                }
                Ok(tasks) => match &tasks[..] {
                    [task] => {
                        (made.state, made.task) = (State::Making, Some(task.clone()));
                        (made.note, made.next) = (None, now);
                    }
                    [] => {
                        made.note = Some(
                            "It isn't on Meshy's list of what you ordered lately, so it probably \
                             never arrived. If you're sure, say that it wasn't made."
                                .to_owned(),
                        );
                    }
                    _ => {
                        made.note = Some(
                            "Several things on Meshy's list could be this one. Look on their \
                             website which of them it is."
                                .to_owned(),
                        );
                    }
                },
            }
            Ok(())
        })?;
        Ok(())
    }
}

impl Workshop {
    pub fn open(
        store: Arc<Store>,
        connections: Arc<Connections>,
        web: Arc<dyn Web>,
        clock: Clock,
        news: News,
    ) -> Result<Self, Error> {
        // Studio went off while these were on their way.
        store.save(|changes| {
            let all: Vec<Record<Made>> = changes.records(MADE, None)?;
            for mut one in all {
                if one.body.state == State::Sending {
                    one.body.state = State::Unclear;
                    one.body.note = Some(
                        "Studio was closed while it sent this, so it isn't clear whether Meshy got \
                         it. Studio won't send it again."
                            .to_owned(),
                    );
                    changes.set_record(MADE, one.id, &one.body)?;
                }
            }
            Ok(())
        })?;
        let shared = Arc::new(Shared {
            store,
            connections,
            web,
            clock,
            news,
            changes: AtomicU64::new(1),
            now: Mutex::default(),
            turn: Condvar::new(),
        });
        let own = shared.clone();
        // Nobody waits for it at the end. See `close`.
        thread::spawn(move || own.run());
        Ok(Self { shared })
    }

    /// Goes up whenever there's something new.
    pub fn changes(&self) -> u64 {
        self.shared.changes.load(Ordering::Acquire)
    }

    /// Everything that was ordered, newest first.
    pub fn list(&self) -> Result<Vec<Record<Made>>, Error> {
        let mut all = self.shared.all()?;
        all.reverse();
        Ok(all)
    }

    /// Whether it can still get colours.
    pub fn can_be_coloured(&self, made: &Made) -> bool {
        made.can_be_coloured(self.shared.seconds())
    }

    /// Orders something for this many credits. `known` is what the user saw when they agreed.
    pub fn order(
        &self,
        wanted: Wanted,
        credits: u32,
        known: &MeshyConnection,
    ) -> Result<RecordId, Error> {
        let shared = &self.shared;
        let now = shared.seconds();
        let current = shared.connections.meshy()?;
        let key = current.key.clone().filter(|_| current.on);
        let key = key.ok_or_else(|| refuse("Meshy is off. You can turn it on under Settings."))?;
        if current.version != known.version {
            let text = "Meshy was changed under Settings. Look at it again, then order.";
            return Err(refuse(text));
        }
        if wanted.credits() != Some(credits) {
            return Err(refuse("That isn't what it costs. Look at the price again."));
        }
        if let Some(words) = wanted.words() {
            let long = words.chars().count();
            if words.trim() != words || !(1..=MOST_WORDS).contains(&long) {
                return Err(refuse("Say what it should be, in up to 800 letters."));
            }
        }
        let made = Made {
            wanted,
            state: State::Waiting,
            credits,
            used: None,
            reserved: credits,
            task: None,
            percent: 0,
            ordered: now,
            finished: None,
            key,
            version: current.version,
            note: None,
            model: None,
            picture: None,
            failures: 0,
            next: now,
            looking: false,
        };
        // Anything that's wrong with it is said at once.
        let key = shared
            .key(&made)
            .map_err(|problem| refuse(&problem.to_string()))?;
        shared.body(&made, &key).map_err(|text| refuse(&text))?;
        let id = shared.store.save(|changes| {
            let all: Vec<Record<Made>> = changes.records(MADE, None)?;
            check_limits(&all, &current.limits, credits, now, None)?;
            changes.add_record(MADE, None, &made)
        })?;
        shared.tell();
        shared.wake();
        Ok(id)
    }

    /// Keeps a picture for an order. The file on the drive may change until that's sent.
    pub fn keep_picture(&self, bytes: Vec<u8>, name: &str) -> Result<i64, Error> {
        let picture = Picture::read(bytes);
        let picture = picture.ok_or_else(|| {
            refuse(
                "Use a PNG or JPEG picture of up to 10 MiB, at least 32 pixels wide and high and at \
                 most 8192.",
            )
        })?;
        let store = &self.shared.store;
        let staged = store.stage(&mut picture.bytes(), name, WISH)?;
        Ok(store.save(|changes| changes.add_asset(&staged))?.0)
    }

    /// Looks in the user's account what became of an order. That's free.
    pub fn look_for(&self, id: RecordId) -> Result<(), Error> {
        let now = self.shared.seconds();
        self.shared.set(id, State::Unclear, |made, _| {
            (made.looking, made.next) = (true, now);
            Ok(())
        })?;
        self.shared.wake();
        Ok(())
    }

    /// The user looked, and it never arrived.
    pub fn never_arrived(&self, id: RecordId) -> Result<(), Error> {
        self.shared.set(id, State::Unclear, |made, _| {
            made.looking = false;
            made.fail_unsent("You said that it wasn't made.");
            Ok(())
        })?;
        Ok(())
    }

    /// What was ordered this month and how much of the limits that is, in credits: today, and this
    /// month.
    pub fn used(&self) -> Result<[u64; 2], Error> {
        let all = self.shared.all()?;
        Ok(since(self.shared.seconds()).map(|since| {
            let those = all.iter().filter(|one| one.body.ordered >= since);
            let used = those.map(|one| one.body.reserved.max(one.body.used.unwrap_or(0)));
            used.map(u64::from).sum()
        }))
    }

    /// Stops. If an order is on its way, it waits a little for the answer, because then it's clear
    /// whether it arrived. Anything else can go on next time.
    pub fn close(&self) {
        let until = Instant::now() + SENDING;
        let mut now = self.shared.lock();
        now.closing = true;
        self.shared.turn.notify_all();
        while !now.ended && !now.asking {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let woken = self.shared.turn.wait_timeout(now, left);
            now = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_months_begin_at_midnight() {
        // 2026-12-24 10:20:30, 2024-02-29 23:59:59, 2027-01-01 00:00:00, and 1970.
        for (now, day, month) in [
            (1_798_107_630, 1_798_070_400, 1_796_083_200),
            (1_709_251_199, 1_709_164_800, 1_706_745_600),
            (1_798_761_600, 1_798_761_600, 1_798_761_600),
            (5, 0, 0),
        ] {
            assert_eq!(since(now), [day, month], "{now}");
        }
    }
}
