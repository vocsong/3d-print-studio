//! A printer that only exists in Studio, to try everything without a real one. It never talks to
//! anything outside.

use crate::{
    Clock,
    link::{
        Abilities, Answer, Change, Contact, Declined, Doing, Job, Link, Look, Picture, Place,
        Receipt, Start, Tray, Trouble,
    },
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

pub const MODEL: &str = "Simulator";
/// The only firmware that this simulator knows orders for.
pub const FIRMWARE: &str = "1.0.0";
/// Warming up, in seconds.
const PREPARING: f64 = 6.0;

/// A simulated printer. Copies of this are the same printer, so a test can keep one.
#[derive(Clone)]
pub struct Simulator(Arc<Mutex<State>>);

pub struct State {
    clock: Clock,
    /// What it would tell now.
    pub look: Look,
    /// `None` while it answers.
    pub trouble: Option<Trouble>,
    /// Its news stops coming in, although it's still there.
    pub silent: bool,
    /// It does what it's asked, but its answer gets lost.
    pub loses_answers: bool,
    /// What it was asked to do, for the tests.
    pub starts: Vec<Start>,
    pub changes: Vec<Change>,
    /// What it was sent and hasn't started.
    pub files: BTreeMap<String, Receipt>,
    /// How long a print takes, in seconds. `None` goes on until somebody ends it.
    length: Option<f64>,
    /// How long the print has been going.
    elapsed: f64,
    last: f64,
    told: Contact,
}

impl Simulator {
    /// A print takes `length` seconds, or goes on until somebody ends it.
    pub fn new(serial: &str, length: Option<f64>, clock: Clock) -> Self {
        let tray =
            |slot: &str, material: Option<&str>, colour: Option<[u8; 3]>, spool: &str| Tray {
                place: Place {
                    unit: "1".to_owned(),
                    slot: slot.to_owned(),
                },
                material: material.map(str::to_owned),
                colour,
                spool: Some(spool.to_owned()),
            };
        let look = Look {
            at: 0.0,
            serial: serial.to_owned(),
            model: MODEL.to_owned(),
            firmware: Some(FIRMWARE.to_owned()),
            doing: Some(Doing::Idle),
            job: None,
            trays: vec![
                tray("A", Some("PLA"), Some([0xFF, 0xFF, 0xFF]), "spool-1"),
                tray("B", Some("PLA"), Some([0x22, 0x33, 0x44]), "spool-2"),
                tray("C", Some("PETG"), Some([0xAA, 0x77, 0x33]), "spool-3"),
                tray("D", None, None, "spool-4"),
            ],
            all_trays: true,
            nozzle: Some(0.4),
            plate: Some("Textured PEI Plate".to_owned()),
            free: Some(1 << 30),
            takes_files: true,
            takes_orders: true,
            camera: true,
            percent: None,
            minutes_left: None,
            bed_heat: Some(24.0),
            nozzle_heat: Some(25.0),
        };
        let last = clock();
        Self(Arc::new(Mutex::new(State {
            clock,
            look,
            trouble: None,
            silent: false,
            loses_answers: false,
            starts: Vec::new(),
            changes: Vec::new(),
            files: BTreeMap::new(),
            length,
            elapsed: 0.0,
            last,
            told: Contact::Connecting,
        })))
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// Another print, as if somebody started it on the printer itself.
    pub fn start_elsewhere(&mut self, job: &str) {
        self.look.doing = Some(Doing::Printing);
        self.look.job = Some(Job {
            id: job.to_owned(),
            sure: true,
            mark: None,
        });
        self.elapsed = PREPARING;
    }

    pub fn end(&mut self, doing: Doing) {
        self.look.doing = Some(doing);
        (self.look.percent, self.look.minutes_left) = (None, None);
        (self.look.bed_heat, self.look.nozzle_heat) = (Some(24.0), Some(25.0));
    }

    /// Lets time pass.
    fn go_on(&mut self) {
        let now = (self.clock)();
        let passed = (now - self.last).max(0.0);
        self.last = now;
        let (Some(length), Some(doing)) = (self.length, self.look.doing) else {
            return;
        };
        if !matches!(doing, Doing::Preparing | Doing::Printing) {
            return;
        }
        self.elapsed += passed;
        let warm = (self.elapsed / PREPARING).min(1.0);
        self.look.bed_heat = Some((24.0 + 41.0 * warm).round());
        self.look.nozzle_heat = Some((25.0 + 195.0 * warm).round());
        if self.elapsed < PREPARING {
            self.look.doing = Some(Doing::Preparing);
            return;
        }
        self.look.doing = Some(Doing::Printing);
        let done = (self.elapsed - PREPARING) / length;
        if done >= 1.0 {
            self.end(Doing::Finished);
        } else {
            self.look.percent = Some((done * 100.0).floor());
            self.look.minutes_left = Some((length * (1.0 - done) / 60.0).ceil() as u32);
        }
    }

    fn takes(&self, until: f64) -> bool {
        self.trouble.is_none()
            && self.look.takes_orders
            && self.look.firmware.as_deref() == Some(FIRMWARE)
            && (self.clock)() < until
    }

    fn answer(&self) -> Answer {
        if self.loses_answers {
            Answer::Lost
        } else {
            Answer::Received
        }
    }
}

impl Link for Simulator {
    fn listen(&mut self) {
        thread::sleep(Duration::from_millis(1));
    }

    fn contact(&mut self) -> Contact {
        let mut state = self.state();
        state.go_on();
        if !state.silent {
            state.look.at = (state.clock)();
            state.told = match state.trouble {
                None => Contact::Ready(Box::new(state.look.clone())),
                Some(trouble) => Contact::Lost(trouble),
            };
        }
        state.told.clone()
    }

    fn abilities(&self, contact: &Contact) -> Abilities {
        let known = matches!(contact, Contact::Ready(look)
            if look.firmware.as_deref() == Some(FIRMWARE));
        Abilities {
            print: known,
            pause: known,
            resume: known,
            stop: known,
            camera: true,
        }
    }

    fn send_file(&mut self, file: &[u8], name: &str) -> Result<Receipt, Declined> {
        let mut state = self.state();
        let ready = state.trouble.is_none() && state.look.takes_files;
        if !ready || state.files.contains_key(name) {
            return Err(Declined);
        }
        let sha256: String = Sha256::digest(file)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let receipt = Receipt {
            name: name.to_owned(),
            sha256,
            size: file.len() as u64,
        };
        state.files.insert(name.to_owned(), receipt.clone());
        Ok(receipt)
    }

    fn start(&mut self, start: &Start) -> Result<Answer, Declined> {
        let mut state = self.state();
        let busy = state.look.doing.is_none_or(Doing::is_busy);
        if busy
            || !state.takes(start.until)
            || state.files.get(&start.file.name) != Some(&start.file)
        {
            return Err(Declined);
        }
        state.files.remove(&start.file.name);
        state.starts.push(start.clone());
        state.elapsed = 0.0;
        state.look.doing = Some(if state.length.is_some() {
            Doing::Preparing
        } else {
            Doing::Printing
        });
        state.look.job = Some(Job {
            id: start.job.clone(),
            sure: true,
            mark: Some(start.mark.clone()),
        });
        Ok(state.answer())
    }

    fn change(&mut self, change: &Change) -> Result<Answer, Declined> {
        let mut state = self.state();
        let same = state
            .look
            .job
            .as_ref()
            .is_some_and(|job| job.id == change.job)
            && state.look.doing == Some(change.doing);
        if !same || !state.takes(change.until) {
            return Err(Declined);
        }
        state.changes.push(change.clone());
        match change.action.leads_to() {
            Doing::Cancelled => state.end(Doing::Cancelled),
            doing => state.look.doing = Some(doing),
        }
        Ok(state.answer())
    }

    /// A drawing, not a photo: the plate, and something on it that grows with the print.
    fn picture(&mut self) -> Option<Picture> {
        const WIDE: i32 = 320;
        const HIGH: i32 = 180;
        let state = self.state();
        if state.trouble.is_some() || !state.look.camera {
            return None;
        }
        let busy = state.look.doing.is_some_and(Doing::is_busy);
        let done = match state.look.doing {
            Some(Doing::Finished) => 100.0,
            _ if busy => state.look.percent.unwrap_or(0.0),
            _ => 0.0,
        };
        let top = 118 - (done * 0.7) as i32;
        let mut rgb = Vec::with_capacity((WIDE * HIGH * 3) as usize);
        for y in 0..HIGH {
            for x in 0..WIDE {
                let edge = 60 - (y - 120) / 2;
                let on_plate = (120..150).contains(&y) && (edge..WIDE - edge).contains(&x);
                let on_print = done > 0.0 && (top..132).contains(&y) && (130..190).contains(&x);
                rgb.extend(if on_print {
                    if (y - top) % 4 == 0 {
                        [0xB8, 0xC4, 0xC9]
                    } else {
                        [0xD5, 0xDD, 0xE0]
                    }
                } else if on_plate {
                    [0x3A, 0x4B, 0x4E]
                } else {
                    [0x16, 0x20, 0x24]
                });
            }
        }
        Some(Picture {
            width: WIDE as u32,
            height: HIGH as u32,
            rgb,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn a_print_takes_its_time_and_then_ends() {
        let now = Arc::new(AtomicU64::new(1000));
        let clock = {
            let now = now.clone();
            Arc::new(move || now.load(Ordering::Relaxed) as f64)
        };
        let mut printer = Simulator::new("S1", Some(100.0), clock);
        let same = printer.clone();
        let after = |seconds: u64| {
            now.fetch_add(seconds, Ordering::Relaxed);
            match same.clone().contact() {
                Contact::Ready(look) => (look.doing.unwrap(), look.percent, look.nozzle_heat),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(after(0), (Doing::Idle, None, Some(25.0)));
        let file = printer.send_file(b"moves", "a").unwrap();
        // The same name twice could be a mistake.
        assert_eq!(printer.send_file(b"moves", "a"), Err(Declined));
        let start = Start {
            job: "job".to_owned(),
            mark: Mark {
                print: 1,
                file: file.sha256.clone(),
            },
            file,
            trays: Vec::new(),
            until: 2000.0,
        };
        assert_eq!(printer.start(&start), Ok(Answer::Received));
        assert_eq!(printer.start(&start), Err(Declined), "it's busy");
        assert_eq!(after(3), (Doing::Preparing, None, Some(123.0)));
        assert_eq!(after(3), (Doing::Printing, Some(0.0), Some(220.0)));
        assert_eq!(after(50), (Doing::Printing, Some(50.0), Some(220.0)));
        let small = printer.picture().unwrap();
        let change = |action: crate::link::Action, doing: Doing| Change {
            action,
            job: "job".to_owned(),
            doing,
            until: 2000.0,
        };
        use crate::link::Action::{Pause, Resume};
        printer.change(&change(Pause, Doing::Printing)).unwrap();
        // Something else happened since somebody looked.
        assert_eq!(
            printer.change(&change(Pause, Doing::Printing)),
            Err(Declined)
        );
        assert_eq!(after(500).0, Doing::Paused);
        printer.change(&change(Resume, Doing::Paused)).unwrap();
        assert_eq!(after(20), (Doing::Printing, Some(70.0), Some(220.0)));
        assert_ne!(printer.picture().unwrap(), small, "it grows");
        assert_eq!(after(31), (Doing::Finished, None, Some(25.0)));
    }

    use crate::link::Mark;
}
