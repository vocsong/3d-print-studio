//! What's kept about printers and prints. Times are in seconds since 1970.

use crate::link::{Action, Doing, Place, Receipt, Tray};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use studio_core::{Changes, Error, JobId, Record};

pub const PRINTER: &str = "printer";

/// For a library that comes from a backup. Its printers may have moved on since that was made, so
/// nothing goes to them until somebody has looked.
pub fn hold_all(changes: &Changes<'_>) -> Result<(), Error> {
    let all: Vec<Record<PrinterRecord>> = changes.records(PRINTER, None)?;
    for mut one in all {
        if !one.body.held {
            one.body.held = true;
            changes.set_record(PRINTER, one.id, &one.body)?;
        }
    }
    Ok(())
}

/// The slices that a printer waits for or prints right now, or that somebody may have to print again
/// because it isn't clear whether they started. What a print took is only noted at its end, and that
/// comes from its slice.
pub fn still_needed(changes: &Changes<'_>) -> Result<BTreeSet<JobId>, Error> {
    let mut needed = BTreeSet::new();
    let printers: Vec<Record<PrinterRecord>> = changes.records(PRINTER, None)?;
    for printer in printers.iter().filter(|printer| !printer.body.removed) {
        let prints: Vec<Record<PrintRecord>> = changes.records(PRINT, Some(printer.id))?;
        let open = |print: &PrintRecord| {
            let printing = print.seen.is_some_and(|seen| !seen.is_over());
            print.stage == Stage::Waiting || print.stage.is_under_way() || printing
        };
        let prints = prints.iter().filter(|print| open(&print.body));
        needed.extend(prints.map(|print| JobId(print.body.slice)));
    }
    Ok(needed)
}

/// These belong to a printer.
pub const PRINT: &str = "print";
pub const ORDER: &str = "printer-order";
pub const ELSEWHERE: &str = "print-from-elsewhere";
pub const CARE: &str = "printer-care";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrinterRecord {
    pub name: String,
    pub kind: Kind,
    pub serial: String,
    /// Goes up when its address or the like changes.
    pub connection: u32,
    pub facts: Facts,
    pub spools: Spools,
    /// Set after a backup was restored. The printer may have moved on since that was made.
    pub held: bool,
    /// The user took it away. Its prints stay in the history.
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// It only exists in Studio.
    Simulator,
    /// A Bambu Lab P2S in the user's network. Studio only listens to it.
    P2s(Address),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Address {
    /// A private address, or a name in the user's network.
    pub host: String,
    /// The SHA-256 of the only certificate that counts.
    pub fingerprint: String,
    /// What the access code is called in the system's password store.
    pub secret: String,
}

/// What somebody checked in person, because the printer doesn't tell.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Facts {
    /// Goes up with every change.
    pub revision: u32,
    pub nozzle: Option<f64>,
    pub plate: Option<String>,
    pub spools: Vec<CheckedSpool>,
    /// They only count while these are the same.
    pub connection: u32,
    pub firmware: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckedSpool {
    pub place: Place,
    pub material: String,
    /// How much is left on it, roughly.
    pub grams: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spools {
    /// Goes up when any of them changes, also when somebody checks one. A print's choice of spools
    /// only counts for one revision.
    pub revision: u32,
    /// As the printer last told them, in order.
    pub trays: Option<Vec<Tray>>,
}

/// One print, from the queue until the end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrintRecord {
    /// What people call it, such as "Plate 1 of Lamp".
    pub name: String,
    /// The job that sliced it.
    pub slice: i64,
    /// The sliced file in the library, with its SHA-256 and size.
    pub file: i64,
    pub sha256: String,
    pub size: u64,
    /// What it's sliced for. The materials are in the order of the file.
    pub materials: Vec<String>,
    pub nozzle: f64,
    pub plate: String,
    /// The spool for each material, and the [`Spools::revision`] they were chosen from.
    pub trays: Vec<Place>,
    pub spools: u32,
    pub stage: Stage,
    /// Why it's in that stage, for the user.
    pub note: Option<String>,
    /// Its turn in the queue. Lower ones go first.
    pub turn: u32,
    /// What the printer calls it.
    pub job: Option<String>,
    /// Until when it may start.
    pub until: Option<f64>,
    pub receipt: Option<Receipt>,
    /// When the order to start may have been sent. Once this is set, it's never sent again.
    pub ordered: Option<f64>,
    pub seen: Option<Seen>,
    pub result: Option<Verdict>,
    /// The print that this one repeats.
    pub again: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// In the queue.
    Waiting,
    /// Taken out of the queue.
    TakenOut,
    /// Its file is on the way.
    Sending,
    /// The printer has the file. The order to start hasn't been sent.
    Sent,
    /// The order to start is being sent.
    Starting,
    /// The printer got the order, but hasn't shown the print yet.
    Accepted,
    /// The order may have been sent, and nobody knows what became of it.
    Unclear,
    /// The printer showed the print. [`PrintRecord::seen`] says what it was doing last.
    Seen,
    /// It never got as far as the order to start.
    NotSent,
    /// Somebody looked, and it hadn't started.
    NotStarted,
}

impl Stage {
    /// Nothing else may happen with the printer until this is over.
    pub fn is_under_way(self) -> bool {
        matches!(
            self,
            Self::Sending | Self::Sent | Self::Starting | Self::Accepted | Self::Unclear
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    pub doing: Doing,
    pub at: f64,
    /// The printer went on to something else, and Studio didn't see how this ended.
    pub lost: bool,
    /// How far it was then, if the printer said so.
    #[serde(default)]
    pub percent: Option<f64>,
}

impl Seen {
    /// Nothing more will come of it.
    pub fn is_over(&self) -> bool {
        self.lost || self.doing.has_ended()
    }
}

/// How a print turned out, in the user's eyes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Good,
    CouldBeBetter,
    Bad,
}

/// A print that somebody started without Studio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElsewhereRecord {
    pub job: String,
    pub seen: Seen,
    pub result: Option<Verdict>,
}

/// Pausing, going on or stopping. Like starting, it's never repeated by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderRecord {
    pub action: Action,
    pub job: String,
    pub doing: Doing,
    pub until: f64,
    pub sent: OrderSent,
    /// When it may have been sent.
    pub ordered: Option<f64>,
    pub outcome: Option<Outcome>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderSent {
    NotYet,
    Never,
    Maybe,
    Received,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// The printer does what it was asked.
    Done,
    /// The print ended in another way first.
    Ended,
    /// The printer has another print now.
    Replaced,
    /// Somebody looked and sorted it out.
    LookedAt,
}

impl OrderRecord {
    pub fn is_under_way(&self) -> bool {
        self.outcome.is_none() && self.sent != OrderSent::Never
    }
}

/// An update or other care of the printer, with everything else on hold until it's over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CareRecord {
    pub step: CareStep,
    pub firmware_before: String,
    /// Studio could print with the firmware from before. Otherwise there's nothing to lose.
    pub printed_before: bool,
    /// What the last check found. `None` if there was none, or if everything was fine.
    pub problem: Option<String>,
    /// The last check was fine.
    pub checked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CareStep {
    /// Leaving LAN mode, on the printer's own screen.
    GoOnline,
    /// The update itself, also there.
    Update,
    /// Back to LAN mode.
    GoOffline,
    /// Studio looks whether everything is back.
    Check,
    Over,
}
