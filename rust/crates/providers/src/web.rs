//! What can be asked of a web service, and what can go wrong. The tests have services of their own,
//! so nothing in them ever leaves this computer.

use serde_json::Value;
use std::{fmt, io::Write, time::Duration};
use studio_core::{Secret, read_strictly};

/// Answers with a model or a picture can be much larger, and say so.
pub const MOST: u64 = 1024 * 1024;

/// Where a service wants its key.
#[derive(Clone, Copy)]
pub enum Key<'a> {
    Bearer(&'a Secret),
    Header(&'a str, &'a Secret),
    /// In the question. Some services know no other way.
    Question(&'a str, &'a Secret),
}

/// One question. It's sent once, whatever happens.
pub struct Request<'a> {
    /// A link that starts with `https://`.
    pub url: &'a str,
    /// Every place that this may go to.
    pub hosts: &'a [&'a str],
    /// Not part of the link, so it can't end up in a message.
    pub key: Option<Key<'a>>,
    /// Makes it a POST.
    pub body: Option<&'a Value>,
    pub most: u64,
    pub within: Duration,
    /// How often it may be sent on to another place. Never with a key or a body.
    pub moves: u32,
}

impl<'a> Request<'a> {
    pub fn new(url: &'a str, hosts: &'a [&'a str]) -> Self {
        Self {
            url,
            hosts,
            key: None,
            body: None,
            most: MOST,
            within: Duration::from_secs(10),
            moves: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The user turned it off in the meantime.
    Off,
    /// The key isn't in the password store, or that's locked.
    NoKey,
    /// There's nothing to look for.
    NoWords,
    /// The link isn't one of those that are allowed.
    Link,
    /// The name leads to something that isn't on the public web.
    Address,
    /// Nothing is known under that name.
    Name,
    /// Too much is going on already.
    Busy,
    Late,
    Network,
    /// Something else pretends to be the service.
    Certificate,
    Moved,
    Key,
    Payment,
    Denied,
    Missing,
    TooMany,
    Refused,
    Down,
    /// The answer breaks off, or can't be read.
    Broken,
    TooLong,
    /// The answer says something else than what the service promises.
    Odd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Problem {
    pub why: Why,
    /// There was an answer, with this number.
    pub status: Option<u16>,
    /// The service wants to be left alone for this many seconds.
    pub wait: Option<u32>,
    /// It's certain that nothing was sent.
    pub unsent: bool,
}

impl From<Why> for Problem {
    fn from(why: Why) -> Self {
        Self {
            why,
            status: None,
            wait: None,
            unsent: matches!(
                why,
                Why::Off
                    | Why::NoKey
                    | Why::NoWords
                    | Why::Link
                    | Why::Address
                    | Why::Name
                    | Why::Busy
                    | Why::Certificate
            ),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.why.fmt(f)
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Why::Off => "It's turned off.",
            Why::NoKey => "Its key can't be read from the system's password store.",
            Why::NoWords => "There are no words to look for.",
            Why::Link => "That link isn't allowed.",
            Why::Address => "Its name leads into a private network, so Studio didn't go there.",
            Why::Name => "It can't be found. Are you online?",
            Why::Busy => "Too much is going on at the moment. Try again in a while.",
            Why::Late => "It took too long.",
            Why::Network => "It can't be reached. Are you online?",
            Why::Certificate => "Its certificate isn't right, so nothing was sent.",
            Why::Moved => "It wants to send Studio somewhere else.",
            Why::Key => "It didn't accept the key.",
            Why::Payment => "It wants to be paid first. Look at your account there.",
            Why::Denied => "It doesn't allow that with this key.",
            Why::Missing => "What was asked for isn't there.",
            Why::TooMany => "It was asked too often. Try again in a while.",
            Why::Refused => "It refused.",
            Why::Down => "It has a problem of its own. Try again later.",
            Why::Broken => "Its answer broke off.",
            Why::TooLong => "Its answer is too long.",
            Why::Odd => "It answered in a way that Studio doesn't understand.",
        })
    }
}

pub trait Web: Send + Sync {
    /// Asks once and writes the answer to `into`. Says how many seconds the service wants to be
    /// left alone, if it does.
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem>;
}

/// Asks for JSON.
pub fn ask(web: &dyn Web, request: &Request<'_>) -> Result<(Value, Option<u32>), Problem> {
    let mut answer = Vec::new();
    let wait = web.ask(request, &mut answer)?;
    let value = read_strictly(&answer).ok_or(Why::Odd)?;
    Ok((value, wait))
}
