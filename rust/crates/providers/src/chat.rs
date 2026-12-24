//! Asks a language model for one answer in JSON. It gets no tools, and Studio never does anything by
//! itself with what it says.

use crate::{
    connections::{ChatPlace, Connections, Service},
    web::{Key, Problem, Request, Web, Why, ask},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, time::Duration};
use studio_core::{Changes, Error, ProjectId, Record, RecordId, Secret, Store, read_strictly};

/// The most letters in a question.
pub const MOST_LETTERS: usize = 4000;
/// The most letters in all that's sent with it.
const MOST_ABOUT: usize = 45_000;
const MOST_ANSWER: usize = 16_384;
/// Longer answers aren't about one change any more.
const MOST_WORDS: u32 = 1400;
/// How many questions are remembered.
const REMEMBERED: usize = 100;
const SENT: &str = "sent";

/// Something that was sent to a language model. Neither the words nor the answer are kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    /// The project and its version that it was about.
    pub project: i64,
    pub revision: i64,
    /// How many parts were described.
    pub parts: usize,
    pub host: String,
    pub model: String,
    /// Without an answer it may have arrived or not.
    pub answered: bool,
}

/// What a question is about.
#[derive(Debug, Clone, Copy)]
pub struct About {
    pub project: ProjectId,
    pub revision: i64,
    pub parts: usize,
}

#[derive(Debug)]
pub enum Trouble {
    /// The user agreed to something else than what's set up now.
    Changed,
    /// Too much was picked.
    TooMuch,
    /// The key is in what would be sent.
    Key,
    Problem(Problem),
    /// The answer can't be used.
    Unclear,
    /// There's no such model. These are there.
    NoModel(Vec<String>),
    Library(Error),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Changed => {
                "The language model was changed under Settings. Look where this goes now, then ask \
                 again."
            }
            Self::TooMuch => "That's too much at once. Pick fewer parts.",
            Self::Key => "Your key is in that text, so nothing was sent.",
            Self::Problem(problem) => return problem.fmt(f),
            Self::Unclear => {
                "The answer wasn't a change that Studio can make. Try to say it more precisely."
            }
            Self::NoModel(_) => "There's no model with that name.",
            Self::Library(error) => return error.fmt(f),
        })
    }
}

impl From<Problem> for Trouble {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<Why> for Trouble {
    fn from(why: Why) -> Self {
        Self::Problem(why.into())
    }
}

impl From<Error> for Trouble {
    fn from(error: Error) -> Self {
        Self::Library(error)
    }
}

/// The last things that were sent, newest first.
pub fn sent(store: &Store) -> Result<Vec<Record<Sent>>, Error> {
    let mut all = store.records(SENT, None)?;
    all.reverse();
    Ok(all)
}

pub fn forget_sent(changes: &Changes<'_>) -> Result<(), Error> {
    let all: Vec<Record<Sent>> = changes.records(SENT, None)?;
    all.iter()
        .try_for_each(|one| changes.delete_record(SENT, one.id))
}

fn remember(store: &Store, about: &About, place: &ChatPlace) -> Result<RecordId, Error> {
    store.save(|changes| {
        let id = changes.add_record(
            SENT,
            None,
            &Sent {
                project: about.project.0,
                revision: about.revision,
                parts: about.parts,
                host: place.host().to_owned(),
                model: place.model.clone(),
                answered: false,
            },
        )?;
        let all: Vec<Record<Sent>> = changes.records(SENT, None)?;
        let mut old = all.iter().rev().skip(REMEMBERED);
        old.try_for_each(|old| changes.delete_record(SENT, old.id))?;
        Ok(id)
    })
}

/// If the user has forgotten it in the meantime, it stays that way.
fn was_answered(store: &Store, id: RecordId) {
    let _ = store.save(|changes| {
        let known: Record<Sent> = changes.record(SENT, id)?;
        let answered = Sent {
            answered: true,
            ..known.body
        };
        changes.set_record(SENT, id, &answered)
    });
}

/// Looks whether the key works and the model is there. Nothing about any project is sent.
pub fn try_out(connections: &Connections, web: &dyn Web) -> Result<(), Trouble> {
    /// More names than this don't help anybody.
    const NAMES: usize = 200;
    let place = connections.chat()?.place;
    let key = connections.key(Service::Chat)?;
    let url = format!("{}/models", place.url);
    let (answer, _) = ask(
        web,
        &Request {
            key: Some(Key::Bearer(&key)),
            within: Duration::from_secs(8),
            ..Request::new(&url, &[place.host()])
        },
    )?;
    let models = answer["data"].as_array().ok_or(Why::Odd)?;
    let names = models.iter().filter_map(|model| model["id"].as_str());
    let names: Vec<_> = names.filter(|name| !name.contains(key.reveal())).collect();
    if names.contains(&&place.model[..]) {
        return Ok(());
    }
    let short = names.into_iter().filter(|name| name.len() <= 120);
    let mut names: Vec<_> = short.take(NAMES).map(str::to_owned).collect();
    names.sort();
    Err(Trouble::NoModel(names))
}

/// Asks once. `task` says what kind of answer is wanted, and `question` is the rest. The user has seen
/// where it goes: `version` is what they agreed to.
pub fn suggest(
    store: &Store,
    connections: &Connections,
    web: &dyn Web,
    version: &str,
    about: &About,
    task: &str,
    question: &Value,
) -> Result<Value, Trouble> {
    let chat = connections.chat()?;
    if !chat.on || chat.version != version {
        return Err(Trouble::Changed);
    }
    let place = chat.place;
    let key = connections.key(Service::Chat)?;
    let text = question.to_string();
    if text.len() > MOST_ABOUT {
        return Err(Trouble::TooMuch);
    }
    if text.contains(key.reveal()) || holds(question, &key) {
        return Err(Trouble::Key);
    }
    // OpenAI has a new name for this. Others still use the old one.
    let most = if place.host() == "api.openai.com" {
        "max_completion_tokens"
    } else {
        "max_tokens"
    };
    let body = json!({
        "model": place.model,
        "response_format": {"type": "json_object"},
        most: MOST_WORDS,
        "messages": [
            {"role": "system", "content": task},
            {"role": "user", "content": text},
        ],
    });
    let url = format!("{}/chat/completions", place.url);
    // First, so nothing can be sent that isn't on the list.
    let id = remember(store, about, &place)?;
    let answer = ask(
        web,
        &Request {
            key: Some(Key::Bearer(&key)),
            body: Some(&body),
            most: 128 * 1024,
            within: Duration::from_secs(25),
            ..Request::new(&url, &[place.host()])
        },
    );
    let arrived = |problem: &Problem| {
        let read = matches!(problem.why, Why::Odd | Why::Broken | Why::TooLong);
        problem.status.is_some() || read
    };
    match &answer {
        // Then there's nothing to list.
        Err(problem) if problem.unsent => {
            let _ = store.save(|changes| changes.delete_record(SENT, id));
        }
        Err(problem) if !arrived(problem) => {}
        _ => was_answered(store, id),
    }
    read(&answer?.0, &key).ok_or(Trouble::Unclear)
}

/// Whether a key is in any text in here, however it's written.
fn holds(value: &Value, key: &Secret) -> bool {
    match value {
        Value::String(text) => text.contains(key.reveal()),
        Value::Array(all) => all.iter().any(|one| holds(one, key)),
        Value::Object(all) => all
            .iter()
            .any(|(name, one)| name.contains(key.reveal()) || holds(one, key)),
        _ => false,
    }
}

/// The JSON that the model wrote.
fn read(answer: &Value, key: &Secret) -> Option<Value> {
    let [choice] = &answer["choices"].as_array()?[..] else {
        return None;
    };
    let message = &choice["message"];
    let empty = |value: &Value| match value {
        Value::Null => true,
        Value::Array(all) => all.is_empty(),
        Value::String(text) => text.is_empty(),
        _ => false,
    };
    let other = ["tool_calls", "function_call", "refusal"];
    let plain = choice["finish_reason"] == "stop"
        && message["role"] == "assistant"
        && other.iter().all(|kind| empty(&message[kind]));
    let content = message["content"].as_str().filter(|_| plain)?;
    if content.chars().count() > MOST_ANSWER {
        return None;
    }
    let value = read_strictly(content.as_bytes())?;
    (!content.contains(key.reveal()) && !holds(&value, key)).then_some(value)
}
