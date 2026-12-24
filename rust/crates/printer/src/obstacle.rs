//! Why something can't be done with a printer right now, in words that say what helps.

use crate::link::{Place, Trouble};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Obstacle {
    Restored,
    Care,
    /// A start whose outcome isn't known.
    Unclear,
    OtherPrint,
    OtherOrder,
    Connecting,
    Lost(Trouble),
    /// The last news is too old to go by.
    Old,
    /// It doesn't say what it's doing.
    Doing,
    Busy,
    CannotPrint,
    CannotDoThat,
    TakesNothing,
    Nozzle {
        needs: f64,
        has: Option<f64>,
    },
    Plate {
        needs: String,
        has: Option<String>,
    },
    SpoolsUnknown,
    SpoolsChanged,
    NoSpool {
        material: String,
    },
    Spool {
        place: Place,
        needs: String,
        has: Option<String>,
    },
    Full,
    /// Something changed after the user looked.
    Changed,
    NotLookedAt,
    TooLate,
    /// The sliced file is gone or was changed.
    File,
    NotWaiting,
    /// It isn't unclear any more, or never was.
    NothingToSettle,
    OtherJob,
    StillBusy,
    Contradiction,
    NotASpool,
    FirmwareUnknown,
    FirmwareNew(String),
    NotNow,
    Gone,
    Serial,
    KnownPrinter,
    Address,
    Fingerprint,
    Code,
    /// Saving failed.
    Store(String),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AMS {}, slot {}", self.unit, self.slot)
    }
}

impl fmt::Display for Obstacle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Restored => {
                "This library comes from a backup, and the printer may have moved on since. Look at \
                 it, then say that it's fine."
            }
            Self::Care => "The printer's care isn't finished yet.",
            Self::Unclear => "It isn't clear whether the last print started. Sort that out first.",
            Self::OtherPrint => "Another print is on its way to the printer.",
            Self::OtherOrder => "The last order to the printer isn't done yet.",
            Self::Connecting => "Studio is still waiting for the printer's first news.",
            Self::Lost(trouble) => return write!(f, "The printer can't be reached. {trouble}"),
            Self::Old => "There's no news from the printer. Is it on?",
            Self::Doing => "The printer doesn't say what it's doing.",
            Self::Busy => "The printer is busy. A paused print still counts.",
            Self::CannotPrint => {
                "Studio can't send prints to this printer yet. Save the sliced file and open it in \
                 Bambu Studio."
            }
            Self::CannotDoThat => "Studio can't do that with this printer yet.",
            Self::TakesNothing => "The printer doesn't take files or orders at the moment.",
            Self::Nozzle { needs, has: None } => {
                return write!(
                    f,
                    "This print needs a {needs} mm nozzle, and the printer doesn't say which one it \
                     has. Look, and fill that in."
                );
            }
            Self::Nozzle {
                needs,
                has: Some(has),
            } => {
                return write!(
                    f,
                    "This print needs a {needs} mm nozzle, but the printer has one of {has} mm."
                );
            }
            Self::Plate { needs, has: None } => {
                return write!(
                    f,
                    "This print needs the {needs}, and the printer doesn't say which one is in it. \
                     Look, and fill that in."
                );
            }
            Self::Plate {
                needs,
                has: Some(has),
            } => {
                return write!(
                    f,
                    "This print needs the {needs}, but the {has} is in the printer."
                );
            }
            Self::SpoolsUnknown => "The printer hasn't said which spools it has.",
            Self::SpoolsChanged => {
                "The spools changed since you chose them for this print. Choose again."
            }
            Self::NoSpool { material } => {
                return write!(f, "Choose a spool of {material} for this print.");
            }
            Self::Spool {
                place,
                needs,
                has: None,
            } => {
                return write!(
                    f,
                    "There's no {needs} in {place}, as far as the printer knows."
                );
            }
            Self::Spool {
                place,
                needs,
                has: Some(has),
            } => return write!(f, "This print needs {needs}, but {place} has {has}."),
            Self::Full => "The printer has no room for the file. Delete some on the printer first.",
            Self::Changed => "Something about the printer changed since you looked. Look again.",
            Self::NotLookedAt => "Look at the printer first, and say so.",
            Self::TooLate => "It took too long, so nothing was sent.",
            Self::File => "The sliced file is damaged or gone. Slice the plate again.",
            Self::NotWaiting => "This print isn't in the queue any more.",
            Self::NothingToSettle => "There's nothing unclear about this any more.",
            Self::OtherJob => "The printer went on to something else, so nothing was sent.",
            Self::StillBusy => "Wait until this print has ended.",
            Self::Contradiction => "The printer says something else than what you filled in.",
            Self::NotASpool => {
                "Only the material of a spool that the printer sees but doesn't know can be filled in."
            }
            Self::FirmwareUnknown => "The printer hasn't said which firmware it has.",
            Self::FirmwareNew(version) => {
                return write!(
                    f,
                    "The printer has firmware {version} now, and Studio's orders haven't been \
                     checked with that."
                );
            }
            Self::NotNow => "That isn't the next step.",
            Self::Gone => "That printer isn't there any more.",
            Self::Serial => {
                "A serial number has letters and digits only. It's on the printer's screen."
            }
            Self::KnownPrinter => "Studio has this printer already.",
            Self::Address => {
                "Fill in the printer's address in your own network, such as 192.168.1.20."
            }
            Self::Fingerprint => "A fingerprint has 64 digits and letters from A to F.",
            Self::Code => "Fill in the access code. It's on the printer's screen.",
            Self::Store(reason) => return write!(f, "It couldn't be saved. {reason}"),
        };
        f.write_str(text)
    }
}

impl From<studio_core::Error> for Obstacle {
    fn from(error: studio_core::Error) -> Self {
        Self::Store(error.to_string())
    }
}
