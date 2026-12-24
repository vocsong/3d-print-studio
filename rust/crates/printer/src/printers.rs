//! All printers together. Each has a thread of its own that listens to it and does what's waiting.
//! Everything else only reads and changes what's known about them.

use crate::{
    Clock,
    device::{Basis, Device, Ended},
    link::{Action, Answer, Change, Declined, Doing, Link, Mark, Picture, Place, Start},
    obstacle::Obstacle,
    p2s,
    records::{
        Address, CareRecord, CareStep, CheckedSpool, ELSEWHERE, ElsewhereRecord, Facts, Kind,
        OrderRecord, PRINT, PRINTER, PrintRecord, PrinterRecord, Spools, Stage, Verdict,
    },
};
use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use studio_core::{AssetId, Error, JobId, Record, RecordId, Secret, Secrets, Store, new_name};
use studio_slicer::slice_result;

/// How often to look for news.
const PAUSE: Duration = Duration::from_millis(400);

/// Makes the link to a printer.
pub type Connect = Box<dyn Fn(RecordId, &PrinterRecord) -> Box<dyn Link> + Send + Sync>;
/// Called when there's something new to show. From any thread.
pub type News = Arc<dyn Fn() + Send + Sync>;

pub struct Printers {
    shared: Arc<Shared>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Without threads, a test decides when something happens.
    alone: bool,
}

struct Shared {
    store: Arc<Store>,
    secrets: Arc<dyn Secrets>,
    clock: Clock,
    connect: Connect,
    news: News,
    ended: Ended,
    changes: AtomicU64,
    closing: AtomicBool,
    devices: Mutex<BTreeMap<RecordId, Device>>,
    lines: Mutex<BTreeMap<RecordId, Arc<Line>>>,
    /// Goes up when there's work, so a thread that's waiting looks at once.
    work: Mutex<u64>,
    wake: Condvar,
}

/// The connection to a printer, and which version of its settings it's made with.
struct Line {
    connection: u32,
    link: Mutex<Box<dyn Link>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a print is made of, and what it needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Needs {
    pub name: String,
    pub materials: Vec<String>,
    pub nozzle: f64,
    pub plate: String,
}

/// A printer as a screen shows it.
#[derive(Debug, Clone)]
pub struct View {
    pub id: RecordId,
    pub record: PrinterRecord,
    pub contact: crate::link::Contact,
    pub abilities: crate::link::Abilities,
    /// The news is new enough to go by.
    pub fresh: bool,
    pub nozzle: Option<f64>,
    pub plate: Option<String>,
    /// The facts that somebody checked, if they still count.
    pub facts: Facts,
    /// In their order.
    pub waiting: Vec<Record<PrintRecord>>,
    /// The others, the newest first.
    pub prints: Vec<Record<PrintRecord>>,
    pub elsewhere: Vec<Record<ElsewhereRecord>>,
    /// An order whose outcome isn't known yet.
    pub order: Option<Record<OrderRecord>>,
    pub care: Option<Record<CareRecord>>,
    pub basis: Basis,
}

/// A print in the history.
#[derive(Debug, Clone)]
pub struct Past {
    pub printer: RecordId,
    pub printer_name: String,
    /// The printer is still there.
    pub present: bool,
    pub id: RecordId,
    pub what: PastPrint,
}

#[derive(Debug, Clone)]
pub enum PastPrint {
    Ours(Box<PrintRecord>),
    Elsewhere(ElsewhereRecord),
}

impl View {
    /// The material in a place, as far as anybody knows.
    pub fn material(&self, place: &Place) -> Option<&str> {
        let checked = self.facts.spools.iter().find(|spool| spool.place == *place);
        let trays = self.record.spools.trays.as_deref().unwrap_or_default();
        let told = || {
            trays
                .iter()
                .find(|tray| tray.place == *place)?
                .material
                .as_deref()
        };
        checked.map(|spool| &spool.material[..]).or_else(told)
    }
}

impl Printers {
    pub fn open(
        store: Arc<Store>,
        secrets: Arc<dyn Secrets>,
        connect: Connect,
        clock: Clock,
        news: News,
        ended: Ended,
    ) -> Result<Self, Error> {
        Self::start(store, secrets, connect, clock, (news, ended), false)
    }

    /// The same, but nothing happens until somebody calls [`Printers::tick`].
    pub fn open_without_threads(
        store: Arc<Store>,
        secrets: Arc<dyn Secrets>,
        connect: Connect,
        clock: Clock,
        news: News,
        ended: Ended,
    ) -> Result<Self, Error> {
        Self::start(store, secrets, connect, clock, (news, ended), true)
    }

    fn start(
        store: Arc<Store>,
        secrets: Arc<dyn Secrets>,
        connect: Connect,
        clock: Clock,
        (news, ended): (News, Ended),
        alone: bool,
    ) -> Result<Self, Error> {
        let devices = store.save(|changes| {
            let printers = changes.records::<PrinterRecord>(PRINTER, None)?;
            let devices = printers.into_iter().map(|printer| {
                let device = Device::open(changes, printer)?;
                Ok((device.id, device))
            });
            devices.collect::<Result<BTreeMap<_, _>, Error>>()
        })?;
        let present = devices.values().filter(|device| !device.record.removed);
        let present: Vec<_> = present.map(|device| device.id).collect();
        let printers = Self {
            shared: Arc::new(Shared {
                store,
                secrets,
                clock,
                connect,
                news,
                ended,
                changes: AtomicU64::new(1),
                closing: AtomicBool::new(false),
                devices: Mutex::new(devices),
                lines: Mutex::default(),
                work: Mutex::new(0),
                wake: Condvar::new(),
            }),
            threads: Mutex::default(),
            alone,
        };
        for id in present {
            printers.listen_to(id);
        }
        Ok(printers)
    }

    fn listen_to(&self, id: RecordId) {
        self.shared.connect(id);
        if self.alone {
            return;
        }
        let shared = self.shared.clone();
        let line = lock(&shared.lines).get(&id).cloned();
        let thread = thread::spawn(move || {
            // Until there's another line, with a thread of its own.
            while !shared.closing.load(Ordering::Acquire)
                && let Some(line) = &line
            {
                let Some(more) = shared.tick(id, line) else {
                    break;
                };
                if !more {
                    shared.wait();
                }
            }
        });
        let mut threads = lock(&self.threads);
        threads.retain(|thread| !thread.is_finished());
        threads.push(thread);
    }

    /// Looks at a printer once, and does one thing that's waiting for it.
    pub fn tick(&self, id: RecordId) {
        let line = lock(&self.shared.lines).get(&id).cloned();
        if let Some(line) = line {
            self.shared.tick(id, &line);
        }
    }

    /// Goes up whenever there's something new to show.
    pub fn changes(&self) -> u64 {
        self.shared.changes.load(Ordering::Acquire)
    }

    fn now(&self) -> f64 {
        (self.shared.clock)()
    }

    /// Changes something about one printer.
    fn with<T, E: From<Obstacle>>(
        &self,
        id: RecordId,
        change: impl FnOnce(&mut Device, &Store, f64) -> Result<T, E>,
    ) -> Result<T, E> {
        let done = {
            let mut devices = lock(&self.shared.devices);
            let device = devices.get_mut(&id).filter(|device| !device.record.removed);
            let device = device.ok_or(Obstacle::Gone)?;
            change(device, &self.shared.store, self.now())
        };
        self.shared.changed();
        self.shared.nudge();
        done
    }

    /// Every printer that's still there, the oldest first.
    pub fn list(&self) -> Vec<View> {
        let devices = lock(&self.shared.devices);
        let present = devices.values().filter(|device| !device.record.removed);
        present.map(|device| self.view(device)).collect()
    }

    /// Every print that went to a printer, or was seen there. The newest first, also of printers that
    /// were taken away.
    pub fn past(&self) -> Vec<Past> {
        let devices = lock(&self.shared.devices);
        let mut all = Vec::new();
        for device in devices.values() {
            let past = |id: RecordId, what: PastPrint| Past {
                printer: device.id,
                printer_name: device.record.name.clone(),
                present: !device.record.removed,
                id,
                what,
            };
            for print in device.prints.values() {
                if !matches!(print.body.stage, Stage::Waiting | Stage::TakenOut) {
                    let body = Box::new(print.body.clone());
                    all.push(past(print.id, PastPrint::Ours(body)));
                }
            }
            for print in device.elsewhere.values() {
                all.push(past(print.id, PastPrint::Elsewhere(print.body.clone())));
            }
        }
        all.sort_by_key(|print| std::cmp::Reverse(print.id));
        all
    }

    fn view(&self, device: &Device) -> View {
        let look = device.fresh(self.now());
        let newest = |print: &&Record<PrintRecord>| {
            !matches!(print.body.stage, Stage::Waiting | Stage::TakenOut)
        };
        View {
            id: device.id,
            record: device.record.clone(),
            contact: device.contact.clone(),
            abilities: device.abilities,
            fresh: look.is_some(),
            nozzle: look.and_then(|look| device.nozzle(look)),
            plate: look.and_then(|look| device.plate(look)).map(str::to_owned),
            facts: look
                .and_then(|look| device.facts(look))
                .cloned()
                .unwrap_or_default(),
            waiting: device.waiting().into_iter().cloned().collect(),
            prints: device
                .prints
                .values()
                .rev()
                .filter(newest)
                .cloned()
                .collect(),
            elsewhere: device.elsewhere.values().rev().cloned().collect(),
            order: device
                .orders
                .values()
                .find(|order| order.body.is_under_way())
                .cloned(),
            care: device.open_care().cloned(),
            basis: device.basis(),
        }
    }

    pub fn add_simulator(&self, name: &str) -> Result<RecordId, Obstacle> {
        let serial = format!("SIM-{}", new_name()[..12].to_uppercase());
        self.add(name, Kind::Simulator, serial)
    }

    /// Adds a P2S that the user already checked: the fingerprint is the one of their own printer.
    pub fn add_p2s(
        &self,
        name: &str,
        serial: &str,
        host: &str,
        fingerprint: &str,
        code: &Secret,
    ) -> Result<RecordId, Obstacle> {
        let serial = serial.trim().to_uppercase();
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"_-".contains(&b);
        if !(1..=64).contains(&serial.len()) || !serial.bytes().all(plain) {
            return Err(Obstacle::Serial);
        }
        let known = self.list().iter().any(|view| view.record.serial == serial);
        if known {
            return Err(Obstacle::KnownPrinter);
        }
        let name = clean_name(name)?;
        let address = self.keep_address(host, fingerprint, code)?;
        let secret = address.secret.clone();
        let added = self.add(&name, Kind::P2s(address), serial);
        if added.is_err() {
            self.forget(&secret);
        }
        added
    }

    /// Reaches a P2S at another place, with another code or another certificate.
    pub fn set_address(
        &self,
        id: RecordId,
        host: &str,
        fingerprint: &str,
        code: &Secret,
    ) -> Result<(), Obstacle> {
        let address = self.keep_address(host, fingerprint, code)?;
        let new = address.secret.clone();
        let old = self.with(id, |device, store, _| {
            let Kind::P2s(old) = device.record.kind.clone() else {
                return Err(Obstacle::NotNow);
            };
            device.set_address(store, address)?;
            Ok(old.secret)
        });
        match old {
            Ok(old) => {
                self.forget(&old);
                self.listen_to(id);
                Ok(())
            }
            Err(problem) => {
                self.forget(&new);
                Err(problem)
            }
        }
    }

    /// Checks an address, and puts the code into the system's password store.
    fn keep_address(
        &self,
        host: &str,
        fingerprint: &str,
        code: &Secret,
    ) -> Result<Address, Obstacle> {
        let host = host.trim().to_lowercase();
        if !p2s::is_usable(&host) {
            return Err(Obstacle::Address);
        }
        let fingerprint = p2s::clean_fingerprint(fingerprint).ok_or(Obstacle::Fingerprint)?;
        let length = code.reveal().chars().count();
        if !(1..=128).contains(&length) || code.reveal().chars().any(char::is_control) {
            return Err(Obstacle::Code);
        }
        let secret = format!("printer-{}", new_name());
        let kept = self.shared.secrets.set(&secret, code);
        kept.map_err(|problem| Obstacle::Store(problem.to_string()))?;
        Ok(Address {
            host,
            fingerprint,
            secret,
        })
    }

    /// A code that nothing uses any more. If the store refuses, it's only a leftover.
    fn forget(&self, secret: &str) {
        let _ = self.shared.secrets.delete(secret);
    }

    fn add(&self, name: &str, kind: Kind, serial: String) -> Result<RecordId, Obstacle> {
        let record = PrinterRecord {
            name: clean_name(name)?,
            kind,
            serial,
            connection: 1,
            facts: Facts::default(),
            spools: Spools::default(),
            held: false,
            removed: false,
        };
        let device = self.shared.store.save(|changes| {
            let id = changes.add_record(PRINTER, None, &record)?;
            Device::open(changes, changes.record(PRINTER, id)?)
        })?;
        let id = device.id;
        lock(&self.shared.devices).insert(id, device);
        self.listen_to(id);
        self.shared.changed();
        Ok(id)
    }

    pub fn rename(&self, id: RecordId, name: &str) -> Result<(), Obstacle> {
        let name = clean_name(name)?;
        self.with(id, |device, store, _| {
            let mut record = device.record.clone();
            record.name = name;
            device.save_record(store, record)
        })
    }

    /// Takes a printer away. What it printed stays in the history.
    pub fn remove(&self, id: RecordId) -> Result<(), Obstacle> {
        let kind = self.with(id, |device, store, _| {
            let print = device.prints.values().any(|print| {
                matches!(
                    print.body.stage,
                    Stage::Sending | Stage::Sent | Stage::Starting
                )
            });
            if print {
                return Err(Obstacle::OtherPrint);
            }
            let mut record = device.record.clone();
            record.removed = true;
            device.save_record(store, record)?;
            Ok(device.record.kind.clone())
        })?;
        if let Kind::P2s(address) = kind {
            self.forget(&address.secret);
        }
        lock(&self.shared.lines).remove(&id);
        Ok(())
    }

    // The queue.

    /// What a finished slice needs from a printer.
    pub fn needs(&self, slice: JobId) -> Result<Needs, Obstacle> {
        let print = self.shared.read_slice(slice)?;
        Ok(Needs {
            name: print.name,
            materials: print.materials,
            nozzle: print.nozzle,
            plate: print.plate,
        })
    }

    /// Puts a finished slice in the queue. It doesn't start by itself. `again` is the print that this
    /// one repeats.
    pub fn queue(
        &self,
        id: RecordId,
        slice: JobId,
        trays: Vec<Place>,
        again: Option<RecordId>,
    ) -> Result<RecordId, Vec<Obstacle>> {
        let mut print = self.shared.read_slice(slice).map_err(|wrong| vec![wrong])?;
        print.again = again.map(|again| again.0);
        self.with(id, |device, store, now| {
            (print.trays, print.spools) = (trays, device.record.spools.revision);
            let wrong = device.check_choice(&print, now);
            if wrong.is_empty() {
                device
                    .queue(store, print)
                    .map_err(|wrong| Many(vec![wrong]))
            } else {
                Err(Many(wrong))
            }
        })
        .map_err(|Many(wrong)| wrong)
    }

    pub fn move_in_queue(&self, id: RecordId, print: RecordId, down: bool) -> Result<(), Obstacle> {
        self.with(id, |device, store, _| {
            device.move_in_queue(store, print, down)
        })
    }

    pub fn take_out(&self, id: RecordId, print: RecordId) -> Result<(), Obstacle> {
        self.with(id, |device, store, _| device.take_out(store, print))
    }

    pub fn choose_spools(
        &self,
        id: RecordId,
        print: RecordId,
        trays: Vec<Place>,
    ) -> Result<(), Vec<Obstacle>> {
        self.with(id, |device, store, now| {
            device.choose_spools(store, print, trays, now).map_err(Many)
        })
        .map_err(|Many(wrong)| wrong)
    }

    // Starting.

    /// What's in the way of a print that's waiting.
    pub fn in_the_way(&self, id: RecordId, print: RecordId) -> Vec<Obstacle> {
        let devices = lock(&self.shared.devices);
        let Some(device) = devices.get(&id) else {
            return vec![Obstacle::Gone];
        };
        match device.prints.get(&print) {
            Some(print) if print.body.stage == Stage::Waiting => {
                device.in_the_way(&print.body, None, false, self.now())
            }
            _ => vec![Obstacle::NotWaiting],
        }
    }

    /// Starts a print, because the user said so. They looked at the printer: its plate is clear, and
    /// the spools are the ones on the screen. `basis` is from the view they saw then.
    pub fn start_print(
        &self,
        id: RecordId,
        print: RecordId,
        basis: &Basis,
    ) -> Result<(), Vec<Obstacle>> {
        self.with(id, |device, store, now| {
            device
                .accept(store, print, basis, new_name(), now)
                .map_err(Many)
        })
        .map_err(|Many(wrong)| wrong)
    }

    /// The user looked at the printer: this print hasn't started. With `again` it goes back into the
    /// queue, as a new print.
    pub fn did_not_start(
        &self,
        id: RecordId,
        print: RecordId,
        again: bool,
    ) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| {
            device.did_not_start(store, print, now)?;
            if again {
                let old = device.prints.get(&print).ok_or(Obstacle::NothingToSettle)?;
                let old = &old.body;
                let new = PrintRecord {
                    note: None,
                    job: None,
                    until: None,
                    receipt: None,
                    ordered: None,
                    seen: None,
                    result: None,
                    again: Some(print.0),
                    ..old.clone()
                };
                device.queue(store, new)?;
            }
            Ok(())
        })
    }

    pub fn order(
        &self,
        id: RecordId,
        action: Action,
        job: &str,
        doing: Doing,
    ) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| {
            device.order(store, action, job, doing, now).map(|_| ())
        })
    }

    /// The user looked at the printer and sorted out what became of the last order.
    pub fn looked_at_order(&self, id: RecordId, order: RecordId) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| {
            device.looked_at_order(store, order, now)
        })
    }

    // Everything around it.

    pub fn check_in_person(
        &self,
        id: RecordId,
        nozzle: Option<f64>,
        plate: Option<String>,
        spools: Vec<CheckedSpool>,
        basis: &Basis,
    ) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| {
            device.check_in_person(store, nozzle, plate, spools, basis, now)
        })
    }

    pub fn begin_care(&self, id: RecordId) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| device.begin_care(store, now))
    }

    pub fn go_on_with_care(&self, id: RecordId, done: CareStep) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| {
            device.go_on_with_care(store, done, now)
        })
    }

    pub fn release(&self, id: RecordId) -> Result<(), Obstacle> {
        self.with(id, |device, store, now| device.release(store, now))
    }

    /// How a print turned out. `print` can be one from elsewhere too.
    pub fn rate(&self, id: RecordId, print: RecordId, result: Verdict) -> Result<(), Obstacle> {
        self.with(id, |device, store, _| {
            if let Some(known) = device.prints.get(&print) {
                let mut body = known.body.clone();
                let seen = body.seen.filter(|seen| seen.doing.has_ended() || seen.lost);
                seen.ok_or(Obstacle::StillBusy)?;
                body.result = Some(result);
                let saved = store.save(|changes| {
                    changes.set_record(PRINT, print, &body)?;
                    changes.record(PRINT, print)
                })?;
                device.prints.insert(print, saved);
                return Ok(());
            }
            let known = device.elsewhere.get(&print).ok_or(Obstacle::Gone)?;
            let mut body = known.body.clone();
            if !body.seen.doing.has_ended() && !body.seen.lost {
                return Err(Obstacle::StillBusy);
            }
            body.result = Some(result);
            let saved = store.save(|changes| {
                changes.set_record(ELSEWHERE, print, &body)?;
                changes.record(ELSEWHERE, print)
            })?;
            device.elsewhere.insert(print, saved);
            Ok(())
        })
    }

    /// What the printer's camera sees. This can take a moment.
    pub fn picture(&self, id: RecordId) -> Option<Picture> {
        let line = lock(&self.shared.lines).get(&id).cloned()?;
        lock(&line.link).picture()
    }

    /// Stops listening. Nothing new is sent, and what may have been sent is settled next time.
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::Release);
        self.shared.nudge();
        for thread in lock(&self.threads).drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Printers {
    fn drop(&mut self) {
        self.close();
    }
}

/// So that `with` can return several obstacles.
struct Many(Vec<Obstacle>);

impl From<Obstacle> for Many {
    fn from(obstacle: Obstacle) -> Self {
        Self(vec![obstacle])
    }
}

fn clean_name(name: &str) -> Result<String, Obstacle> {
    let name = name.trim();
    let usable = !name.is_empty() && name.chars().count() <= 120;
    if usable && !name.chars().any(char::is_control) {
        Ok(name.to_owned())
    } else {
        Err(Error::Invalid("Give the printer a name of up to 120 characters.").into())
    }
}

impl Shared {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Release);
        (self.news)();
    }

    fn nudge(&self) {
        *lock(&self.work) += 1;
        self.wake.notify_all();
    }

    fn wait(&self) {
        let work = lock(&self.work);
        let before = *work;
        let still = |work: &mut u64| *work == before && !self.closing.load(Ordering::Acquire);
        let _ = self.wake.wait_timeout_while(work, PAUSE, still);
    }

    fn connect(&self, id: RecordId) {
        let devices = lock(&self.devices);
        if let Some(device) = devices.get(&id) {
            let line = Line {
                connection: device.record.connection,
                link: Mutex::new((self.connect)(id, &device.record)),
            };
            lock(&self.lines).insert(id, Arc::new(line));
        }
    }

    /// `None` once the printer is gone. Otherwise whether there may be more to do.
    fn tick(&self, id: RecordId, line: &Line) -> Option<bool> {
        let mut link = lock(&line.link);
        link.listen();
        self.look(id, line, &mut **link)?;
        if self.closing.load(Ordering::Acquire) {
            return None;
        }
        let (order, print) = {
            let devices = lock(&self.devices);
            let device = devices.get(&id)?;
            (device.to_order(), device.to_send().map(|print| print.id))
        };
        // Stop matters more than the next print.
        if let Some(order) = order {
            self.send_order(id, order, line, &mut **link);
        } else if let Some(print) = print {
            self.send_print(id, print, line, &mut **link);
        }
        Some(order.is_some() || print.is_some())
    }

    /// Takes in the newest news.
    fn look(&self, id: RecordId, line: &Line, link: &mut dyn Link) -> Option<()> {
        let contact = link.contact();
        let abilities = link.abilities(&contact);
        let news = {
            let mut devices = lock(&self.devices);
            let device = devices.get_mut(&id)?;
            if device.record.removed || device.record.connection != line.connection {
                return None;
            }
            // If saving fails, the next look tries it again.
            let now = (self.clock)();
            device.take(&self.store, contact, abilities, now, &self.ended)
        };
        if news.unwrap_or(true) {
            self.changed();
        }
        Some(())
    }

    fn change<T>(
        &self,
        id: RecordId,
        how: impl FnOnce(&mut Device, &Store, f64) -> T,
    ) -> Option<T> {
        let mut devices = lock(&self.devices);
        let done = how(devices.get_mut(&id)?, &self.store, (self.clock)());
        drop(devices);
        self.changed();
        Some(done)
    }

    /// Sends a file and starts it. Until the order to start, anything that's wrong ends it for sure.
    fn send_print(&self, id: RecordId, print: RecordId, line: &Line, link: &mut dyn Link) {
        let sent = self.try_to_send(id, print, line, link);
        if let Err(why) = sent {
            self.change(id, |device, store, _| device.not_sent(store, print, &why));
        }
    }

    fn try_to_send(
        &self,
        id: RecordId,
        print: RecordId,
        line: &Line,
        link: &mut dyn Link,
    ) -> Result<(), Obstacle> {
        let may = |from: Stage| {
            let devices = lock(&self.devices);
            let device = devices.get(&id).ok_or(Obstacle::Gone)?;
            device.may_go_on(print, from, (self.clock)())
        };
        let record = may(Stage::Sending)?;
        // Reading it also proves that nothing in it changed.
        let read = || {
            let asset = self.store.asset(AssetId(record.file)).ok();
            let same = asset.is_some_and(|a| a.sha256 == record.sha256 && a.size == record.size);
            let bytes = self.store.read_asset(AssetId(record.file)).ok();
            bytes.filter(|_| same).ok_or(Obstacle::File)
        };
        let file = read()?;
        self.look(id, line, link).ok_or(Obstacle::Gone)?;
        may(Stage::Sending)?;
        let name = format!("{}.gcode.3mf", record.job.as_deref().unwrap_or_default());
        let receipt = catch_unwind(AssertUnwindSafe(|| link.send_file(&file, &name)));
        let receipt = receipt.unwrap_or(Err(Declined));
        let receipt = receipt.map_err(|Declined| Obstacle::TakesNothing)?;
        if receipt.name != name || receipt.sha256 != record.sha256 || receipt.size != record.size {
            return Err(Obstacle::File);
        }
        self.change(id, |device, store, _| {
            device.arrived(store, print, receipt.clone())
        })
        .ok_or(Obstacle::Gone)??;
        drop(file);
        read()?;

        // The printer may have changed while the file was on its way.
        self.look(id, line, link).ok_or(Obstacle::Gone)?;
        let start = self.change(id, |device, store, now| {
            let record = device.may_go_on(print, Stage::Sent, now)?;
            let until = record.until.ok_or(Obstacle::TooLate)?;
            device.about_to_start(store, print, now)?;
            Ok::<_, Obstacle>(Start {
                job: record.job.clone().unwrap_or_default(),
                mark: Mark {
                    print: print.0,
                    file: record.sha256.clone(),
                },
                file: receipt,
                trays: record.trays.clone(),
                until,
            })
        });
        let start = start.ok_or(Obstacle::Gone)??;
        if self.closing.load(Ordering::Acquire) || (self.clock)() >= start.until {
            return Err(Obstacle::TooLate);
        }
        // From here on nobody can be sure that the printer didn't get it, unless it says so.
        let answer = catch_unwind(AssertUnwindSafe(|| link.start(&start)));
        match answer {
            Ok(Err(Declined)) => return Err(Obstacle::TakesNothing),
            Ok(Ok(answer)) => {
                self.change(id, |device, store, _| device.answered(store, print, answer));
            }
            Err(_) => {
                self.change(id, |device, store, _| {
                    device.answered(store, print, Answer::Lost);
                });
            }
        }
        Ok(())
    }

    fn send_order(&self, id: RecordId, order: RecordId, line: &Line, link: &mut dyn Link) {
        let send = |link: &mut dyn Link| {
            self.look(id, line, link).ok_or(Obstacle::Gone)?;
            let record = self
                .change(id, |device, store, now| {
                    device.about_to_order(store, order, now)
                })
                .ok_or(Obstacle::Gone)??;
            if self.closing.load(Ordering::Acquire) || (self.clock)() >= record.until {
                return Err(Obstacle::TooLate);
            }
            let change = Change {
                action: record.action,
                job: record.job,
                doing: record.doing,
                until: record.until,
            };
            match catch_unwind(AssertUnwindSafe(|| link.change(&change))) {
                Ok(Ok(answer)) => Ok(answer),
                Ok(Err(Declined)) => Err(Obstacle::OtherJob),
                Err(_) => Ok(Answer::Lost),
            }
        };
        let sent = send(link);
        self.change(id, |device, store, _| {
            device.order_ended(store, order, sent)
        });
    }

    /// Everything about a print that comes from its slice.
    fn read_slice(&self, slice: JobId) -> Result<PrintRecord, Obstacle> {
        let job = self.store.job(slice).map_err(|error| match error {
            // The user deleted it, alone or with its project.
            Error::NotFound(_) => Obstacle::File,
            other => other.into(),
        })?;
        let request = studio_slicer::slice_request(&job)?;
        let slice = slice_result(&job)?;
        let file = self.store.asset(AssetId(slice.file))?;
        Ok(PrintRecord {
            name: request.name,
            slice: job.id.0,
            file: file.id.0,
            sha256: file.sha256,
            size: file.size,
            materials: vec![slice.profile.material.trim().to_uppercase()],
            nozzle: slice.profile.nozzle,
            plate: slice.profile.bed,
            trays: Vec::new(),
            spools: 0,
            stage: Stage::Waiting,
            note: None,
            turn: 0,
            job: None,
            until: None,
            receipt: None,
            ordered: None,
            seen: None,
            result: None,
            again: None,
        })
    }
}
