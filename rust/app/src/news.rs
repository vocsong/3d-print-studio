//! What ends or needs somebody while the user is in another program. The system says so then.

use crate::{
    Tell,
    engine::{Engine, RECENT_JOBS},
    text::duration,
    theme,
};
use eframe::egui::Ui;
use std::collections::{HashMap, HashSet};
use studio_core::{Job, JobId, JobState, RecordId};
use studio_printer::{View, link::Doing, records::Stage};
use studio_providers::made::State;
use studio_slicer::{SLICE, slice_request, slice_result};

/// What it's called in the settings.
const WANTED: &str = "news.tell";

/// Whether the user wants to hear about it. Until they say otherwise, they do.
pub fn wants_news(engine: &Engine) -> bool {
    let wanted = engine.store.setting(WANTED);
    wanted.ok().flatten().unwrap_or(true)
}

/// Goes in the settings.
pub fn show_choice(ui: &mut Ui, engine: &Engine, tell: &mut Tell, problem: &mut Option<String>) {
    let mut wanted = wants_news(engine);
    let text = "Tell me when I'm in another program and something is done or needs me";
    if ui.checkbox(&mut wanted, text).changed() {
        let saved = engine.step(|changes| changes.save_setting(WANTED, &wanted));
        *problem = saved.err().map(|error| error.to_string());
    }
    ui.weak(
        "That's when a plate is sliced, a print ends or pauses, or a model from Meshy is there.",
    );
    if ui.button("Show me one").clicked() {
        tell("Vocs 3D Studio", "This is what it looks like.");
    }
    if let Some(problem) = problem {
        ui.colored_label(theme::ERROR, problem);
    }
}

/// A message for the user: what it's about, and one line more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub text: String,
}

/// Remembers how everything was, to notice what changes.
#[derive(Default)]
pub struct News {
    /// `None` until it has looked once. What was before that isn't news.
    changes: Option<[u64; 3]>,
    /// The slices that have ended.
    slices: HashSet<JobId>,
    prints: HashMap<RecordId, How>,
    /// What Meshy makes.
    models: HashMap<RecordId, State>,
}

/// How a print is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// Nobody knows whether it started.
    Unclear,
    Seen(Doing),
    Other,
}

fn message(title: String, text: impl Into<String>) -> Option<Message> {
    let text = text.into();
    Some(Message { title, text })
}

impl News {
    /// What the user may want to know, since the last time this looked.
    pub fn look(&mut self, engine: &Engine) -> Vec<Message> {
        let now = [
            engine.changes(),
            engine.printers.changes(),
            engine.workshop.changes(),
        ];
        if self.changes == Some(now) {
            return Vec::new();
        }
        let first = self.changes.replace(now).is_none();
        let mut all = Vec::new();
        for job in engine.store.recent_jobs(RECENT_JOBS).unwrap_or_default() {
            let ended = job.kind == SLICE && !job.is_unfinished() && engine.is_news(job.id);
            if ended && self.slices.insert(job.id) {
                all.extend(about_slice(&job));
            }
        }
        for view in engine.printers.list() {
            self.look_at(&view, &mut all);
        }
        for made in engine.workshop.list().unwrap_or_default() {
            let (state, before) = (
                made.body.state,
                self.models.insert(made.id, made.body.state),
            );
            if before.is_some_and(|before| before != state) {
                all.extend(about_model(state, made.body.note.as_deref()));
            }
        }
        if first {
            all.clear();
        }
        all
    }

    fn look_at(&mut self, view: &View, all: &mut Vec<Message>) {
        let printer = &view.record.name;
        let ours = view.prints.iter().map(|print| {
            let how = match (print.body.stage, print.body.seen) {
                (Stage::Unclear, _) => How::Unclear,
                (Stage::Seen, Some(seen)) if !seen.lost => How::Seen(seen.doing),
                _ => How::Other,
            };
            (print.id, &print.body.name[..], how)
        });
        let elsewhere = view.elsewhere.iter().map(|print| {
            let seen = print.body.seen;
            let how = if seen.lost {
                How::Other
            } else {
                How::Seen(seen.doing)
            };
            (print.id, "A print that didn't come from here", how)
        });
        for (id, name, how) in ours.chain(elsewhere) {
            // One that's new may have ended long ago.
            let before = self.prints.insert(id, how);
            if before.is_some_and(|before| before != how) {
                all.extend(about_print(printer, name, how));
            }
        }
    }
}

fn about_slice(job: &Job) -> Option<Message> {
    let name = slice_request(job).ok()?.name;
    match job.state {
        JobState::Completed => {
            let slice = slice_result(job).ok()?;
            let (time, grams) = (duration(slice.summary.seconds), slice.summary.grams);
            let material = &slice.profile.material;
            message(
                format!("{name} is sliced"),
                format!("It takes {time} and {grams:.1} g of {material}."),
            )
        }
        JobState::Failed => {
            let reason = job.error.as_deref().unwrap_or("It didn't work.");
            message(format!("{name} wasn't sliced"), reason)
        }
        // The user did that.
        _ => None,
    }
}

fn about_print(printer: &str, name: &str, how: How) -> Option<Message> {
    match how {
        How::Unclear => message(
            format!("{printer} needs you"),
            format!("It isn't clear whether this started: {name}."),
        ),
        How::Seen(Doing::Paused) => message(
            format!("{printer} is paused"),
            format!("It waits with this: {name}."),
        ),
        How::Seen(Doing::Finished) => message(format!("{printer} is done"), name),
        How::Seen(Doing::Failed) => message(
            format!("{printer} had to give up"),
            format!("Look at it: {name}."),
        ),
        How::Seen(Doing::Cancelled) => message(format!("{printer} was stopped"), name),
        How::Seen(Doing::Idle | Doing::Preparing | Doing::Printing) | How::Other => None,
    }
}

fn about_model(state: State, note: Option<&str>) -> Option<Message> {
    match state {
        State::Ready => message(
            "Your model is ready".to_owned(),
            "It's under Find a model, where you ordered it.",
        ),
        State::Failed => message(
            "Your model wasn't made".to_owned(),
            note.unwrap_or("Look under Find a model."),
        ),
        State::Unclear => message(
            "Look at your order with Meshy".to_owned(),
            "It isn't clear whether it arrived.",
        ),
        State::Waiting | State::Sending | State::Making | State::Fetching => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use studio_core::{Error, RunningJob, Store};
    use studio_slicer::{SliceRequest, made_up_slice, queue_slice, save_slice};
    use studio_worker::Worker;

    fn queue(store: &Store, name: &str) -> JobId {
        let request = SliceRequest {
            project: 1,
            revision: 1,
            plate: "1".to_owned(),
            profile: "made-up-pla".to_owned(),
            hash: String::new(),
            accepted: false,
            name: name.to_owned(),
        };
        queue_slice(store, &request).unwrap()
    }

    fn slice(store: &Store, name: &str, problem: Option<&str>) {
        queue(store, name);
        let work = |_: &RunningJob<'_>| match problem {
            None => made_up_slice(store),
            Some(problem) => Err(Error::Job(problem.to_owned())),
        };
        store.run_next_job(SLICE, work, save_slice).unwrap();
    }

    #[test]
    fn every_slice_is_said_once_when_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        slice(&store, "Old", None);
        let worker = Worker::this_program().unwrap();
        let engine = Engine::start(store, worker, None, Arc::new(|| {}));
        let engine = engine.unwrap().at_rest();
        let mut news = News::default();
        let mut said = || {
            engine.changed();
            let all = news.look(&engine).into_iter();
            all.map(|m| format!("{}: {}", m.title, m.text))
                .collect::<Vec<_>>()
        };
        // What was before isn't news.
        assert!(said().is_empty());
        let store = &engine.store;
        slice(store, "Lamp", None);
        slice(store, "Shelf", Some("It doesn't fit."));
        assert_eq!(
            said(),
            [
                "Shelf wasn't sliced: It doesn't fit.",
                "Lamp is sliced: It takes 1 min and 0.3 g of PLA."
            ]
        );
        assert!(said().is_empty());
        // The user knows about this one.
        store.cancel_job(queue(store, "Owl")).unwrap();
        // Other work is over in a moment.
        let import = store.save(|c| c.queue_job("import", &json!({}))).unwrap();
        store.cancel_job(import).unwrap();
        assert!(said().is_empty());
        // If its entry is deleted, older ones don't come back.
        let done = store.jobs(SLICE).unwrap();
        store
            .save(|c| c.delete_job(done.last().unwrap().id))
            .unwrap();
        assert!(said().is_empty());
    }

    #[test]
    fn a_print_is_said_when_somebody_should_know() {
        let said = |how| about_print("Workshop", "Lamp", how).map(|m| m.title);
        for (how, title) in [
            (How::Unclear, "Workshop needs you"),
            (How::Seen(Doing::Paused), "Workshop is paused"),
            (How::Seen(Doing::Finished), "Workshop is done"),
            (How::Seen(Doing::Failed), "Workshop had to give up"),
            (How::Seen(Doing::Cancelled), "Workshop was stopped"),
        ] {
            assert_eq!(said(how).as_deref(), Some(title));
        }
        for doing in [Doing::Idle, Doing::Preparing, Doing::Printing] {
            assert_eq!(said(How::Seen(doing)), None);
        }
        assert_eq!(said(How::Other), None);
    }

    #[test]
    fn a_model_is_said_when_it_is_there_or_never_will_be() {
        let said = |state| about_model(state, Some("No credits left.")).map(|m| m.text);
        assert!(said(State::Ready).is_some() && said(State::Unclear).is_some());
        assert_eq!(said(State::Failed).as_deref(), Some("No credits left."));
        for state in [
            State::Waiting,
            State::Sending,
            State::Making,
            State::Fetching,
        ] {
            assert_eq!(said(state), None);
        }
    }
}
