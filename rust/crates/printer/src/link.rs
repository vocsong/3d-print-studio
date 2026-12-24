//! What a printer tells, and what can be asked of it. There's one kind of link for each kind of
//! printer.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Doing {
    Idle,
    Preparing,
    Printing,
    Paused,
    Finished,
    Failed,
    Cancelled,
}

impl Doing {
    /// A paused print still counts.
    pub fn is_busy(self) -> bool {
        matches!(self, Self::Preparing | Self::Printing | Self::Paused)
    }

    pub fn has_ended(self) -> bool {
        matches!(self, Self::Finished | Self::Failed | Self::Cancelled)
    }
}

/// Where a spool can be. Both parts are the printer's own names, and mean nothing else.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub unit: String,
    pub slot: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tray {
    pub place: Place,
    /// In capitals, such as `PLA`. `None` if the printer doesn't know.
    pub material: Option<String>,
    pub colour: Option<[u8; 3]>,
    /// Tells this spool from any other. `None` if the printer can't.
    pub spool: Option<String>,
}

/// What Studio gives a print, so it knows it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub print: i64,
    /// The SHA-256 of the sliced file.
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    /// The number really tells this job from every other one. Without that it's only a hint, and
    /// nothing is ever done to it.
    pub sure: bool,
    /// `None` if it came from somewhere else.
    pub mark: Option<Mark>,
}

/// Everything from one look at a printer. What it didn't tell is `None`, never what it was before.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// When this came in, in seconds since 1970.
    pub at: f64,
    pub serial: String,
    pub model: String,
    pub firmware: Option<String>,
    pub doing: Option<Doing>,
    pub job: Option<Job>,
    pub trays: Vec<Tray>,
    /// Whether that's all of them.
    pub all_trays: bool,
    /// In millimetres.
    pub nozzle: Option<f64>,
    pub plate: Option<String>,
    /// Room for files, in bytes.
    pub free: Option<u64>,
    /// Whether it takes these at the moment.
    pub takes_files: bool,
    pub takes_orders: bool,
    pub camera: bool,
    pub percent: Option<f64>,
    pub minutes_left: Option<u32>,
    /// In degrees Celsius.
    pub bed_heat: Option<f64>,
    pub nozzle_heat: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Unreachable,
    /// Its answers can't be read.
    Odd,
    /// It isn't on this network.
    NotLocal,
    /// Something else answers there, or it got a new certificate.
    Certificate,
    AccessCode,
    /// The access code can't be read from the system's password store.
    Secret,
    /// It says that it's another printer.
    Identity,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable => "It doesn't answer. Is it on, and in the same network?",
            Self::Odd => "It answers in a way that Studio doesn't understand.",
            Self::NotLocal => "That address isn't in your own network.",
            Self::Certificate => {
                "What answers there has another certificate than the one you confirmed, so Studio \
                 didn't log in."
            }
            Self::AccessCode => "It doesn't accept the access code.",
            Self::Secret => "The access code can't be read from the system's password store.",
            Self::Identity => "It says that it's another printer.",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Contact {
    /// Nothing has come in yet.
    Connecting,
    Ready(Box<Look>),
    /// Trying again helps.
    Lost(Trouble),
    /// Trying again doesn't help. Somebody has to change something.
    Refused(Trouble),
}

/// What's known to work with a printer and its firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Abilities {
    /// Taking a file and starting it.
    pub print: bool,
    pub pause: bool,
    pub resume: bool,
    pub stop: bool,
    pub camera: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Pause,
    Resume,
    Stop,
}

impl Action {
    /// What the printer does once that worked.
    pub fn leads_to(self) -> Doing {
        match self {
            Self::Pause => Doing::Paused,
            Self::Resume => Doing::Printing,
            Self::Stop => Doing::Cancelled,
        }
    }

    /// Whether it makes sense while the printer does this.
    pub fn fits(self, doing: Doing) -> bool {
        match self {
            Self::Pause => doing == Doing::Printing,
            Self::Resume => doing == Doing::Paused,
            Self::Stop => doing.is_busy(),
        }
    }
}

/// The printer has a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    /// What the print is called from now on.
    pub job: String,
    pub mark: Mark,
    pub file: Receipt,
    /// Where the filaments are, in the order of the file.
    pub trays: Vec<Place>,
    /// Afterwards it mustn't start any more, in seconds since 1970.
    pub until: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub action: Action,
    /// The job it's about, and what that is doing. If either is different, nothing may happen.
    pub job: String,
    pub doing: Doing,
    pub until: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// It got the order. That doesn't mean that it does it.
    Received,
    /// Nobody knows whether it got the order.
    Lost,
}

/// It's certain that the printer didn't do it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declined;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

pub trait Link: Send {
    /// Waits a moment for news. Takes care of connecting too.
    fn listen(&mut self);
    /// The newest news.
    fn contact(&mut self) -> Contact;
    fn abilities(&self, contact: &Contact) -> Abilities;
    /// `name` must be new to the printer.
    fn send_file(&mut self, file: &[u8], name: &str) -> Result<Receipt, Declined>;
    fn start(&mut self, start: &Start) -> Result<Answer, Declined>;
    fn change(&mut self, change: &Change) -> Result<Answer, Declined>;
    fn picture(&mut self) -> Option<Picture>;
}
