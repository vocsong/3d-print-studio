//! One printer, as far as Studio knows: what it told last, what's waiting for it, and what it was
//! asked to do. Everything that changes here is saved first.

use crate::{
    link::{Abilities, Action, Answer, Contact, Doing, Look, Mark, Place, Receipt, Tray, Trouble},
    obstacle::Obstacle,
    records::{
        Address, CARE, CareRecord, CareStep, CheckedSpool, ELSEWHERE, ElsewhereRecord, Facts, Kind,
        ORDER, OrderRecord, OrderSent, Outcome, PRINT, PRINTER, PrintRecord, PrinterRecord, Seen,
        Spools, Stage,
    },
    report, simulator,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, sync::Arc};
use studio_core::{Changes, Error, Record, RecordId, Store};

/// News counts for this many seconds.
pub const FRESH: f64 = 12.0;
/// A print has to be under way this soon after the user started it.
pub const START_WITHIN: f64 = 600.0;
/// An order such as Stop only makes sense right away.
pub const ORDER_WITHIN: f64 = 15.0;

const CLOSED: &str = "Studio was closed before it was sent.";
const CLOSED_AFTER: &str = "Studio was closed right after the order to start.";
const NO_ANSWER: &str = "The printer didn't answer the order to start.";
const NO_SIGN: &str = "The printer never showed this print.";
const ORDER_CLOSED: &str = "Studio was closed right after this order.";
const ORDER_NO_ANSWER: &str = "The printer didn't answer.";
const ORDER_NO_SIGN: &str = "The printer doesn't show that it did this.";

/// Called with a printer and a print of it that's over, while that's being saved.
pub type Ended = Arc<
    dyn Fn(&Changes<'_>, RecordId, &Record<PrintRecord>) -> std::result::Result<(), Error>
        + Send
        + Sync,
>;

type Saved<T> = BTreeMap<RecordId, Record<T>>;
pub type Result<T> = std::result::Result<T, Obstacle>;

pub struct Device {
    pub id: RecordId,
    pub record: PrinterRecord,
    pub contact: Contact,
    pub abilities: Abilities,
    /// Goes up when something changes that a decision about the printer depends on.
    safety: u64,
    pub prints: Saved<PrintRecord>,
    pub orders: Saved<OrderRecord>,
    pub elsewhere: Saved<ElsewhereRecord>,
    pub care: Saved<CareRecord>,
    /// What the user saw when they started a print or gave an order.
    agreed: BTreeMap<RecordId, Basis>,
}

/// Everything that a decision was based on. If any of it changes, somebody has to look again.
#[derive(Debug, Clone, PartialEq)]
pub struct Basis {
    safety: u64,
    connection: u32,
    facts: u32,
    spools: u32,
    firmware: Option<String>,
    abilities: Abilities,
}

/// What matters about the printer, without what changes all the time.
fn essence(contact: &Contact) -> Contact {
    match contact {
        Contact::Ready(look) => Contact::Ready(Box::new(Look {
            at: 0.0,
            // A changed spool is noticed by its own number.
            trays: Vec::new(),
            free: None,
            camera: false,
            percent: None,
            minutes_left: None,
            bed_heat: None,
            nozzle_heat: None,
            ..(**look).clone()
        })),
        other => other.clone(),
    }
}

fn load<T: DeserializeOwned>(
    changes: &Changes<'_>,
    kind: &str,
    owner: RecordId,
) -> std::result::Result<Saved<T>, Error> {
    let records = changes.records(kind, Some(owner))?;
    Ok(records
        .into_iter()
        .map(|record| (record.id, record))
        .collect())
}

fn put<T: Serialize + DeserializeOwned>(
    changes: &Changes<'_>,
    kind: &str,
    id: RecordId,
    body: &T,
) -> std::result::Result<Record<T>, Error> {
    changes.set_record(kind, id, body)?;
    changes.record(kind, id)
}

/// Saves a changed copy, and only then takes it over.
fn change<T: Clone + Serialize + DeserializeOwned>(
    store: &Store,
    all: &mut Saved<T>,
    kind: &str,
    id: RecordId,
    how: impl FnOnce(&mut T),
) -> std::result::Result<(), Error> {
    let known = all.get(&id).ok_or(Error::NotFound("record"))?;
    let mut body = known.body.clone();
    how(&mut body);
    let saved = store.save(|changes| put(changes, kind, id, &body))?;
    all.insert(id, saved);
    Ok(())
}

/// The same for a print that was seen. If it's over then, `ended` hears about it in the same step. If
/// that fails, nothing of it is saved, but what the printer said is.
fn change_seen(
    store: &Store,
    prints: &mut Saved<PrintRecord>,
    (printer, ended): (RecordId, &Ended),
    id: RecordId,
    how: impl FnOnce(&mut PrintRecord),
) -> std::result::Result<(), Error> {
    let known = prints.get(&id).ok_or(Error::NotFound("record"))?;
    let mut body = known.body.clone();
    how(&mut body);
    let saved = store.save(|changes| {
        let saved = put(changes, PRINT, id, &body)?;
        if body.seen.is_some_and(|seen| seen.is_over()) {
            let _ = changes.attempt(|changes| ended(changes, printer, &saved));
        }
        Ok(saved)
    })?;
    prints.insert(id, saved);
    Ok(())
}

fn add<T: Serialize + DeserializeOwned>(
    store: &Store,
    all: &mut Saved<T>,
    kind: &str,
    owner: RecordId,
    body: &T,
) -> std::result::Result<RecordId, Error> {
    let saved = store.save(|changes| {
        let id = changes.add_record(kind, Some(owner), body)?;
        changes.record(kind, id)
    })?;
    let id = saved.id;
    all.insert(id, saved);
    Ok(id)
}

impl Device {
    /// Reads a printer after Studio started. Whatever was going on when it stopped is settled here:
    /// nothing is sent again.
    pub fn open(
        changes: &Changes<'_>,
        printer: Record<PrinterRecord>,
    ) -> std::result::Result<Self, Error> {
        let id = printer.id;
        let mut prints: Saved<PrintRecord> = load(changes, PRINT, id)?;
        for print in prints.values_mut() {
            let (stage, note) = match print.body.stage {
                Stage::Sending | Stage::Sent => (Stage::NotSent, CLOSED),
                Stage::Starting | Stage::Accepted => (Stage::Unclear, CLOSED_AFTER),
                _ => continue,
            };
            (print.body.stage, print.body.note) = (stage, Some(note.to_owned()));
            *print = put(changes, PRINT, print.id, &print.body)?;
        }
        let mut orders: Saved<OrderRecord> = load(changes, ORDER, id)?;
        for order in orders
            .values_mut()
            .filter(|order| order.body.is_under_way())
        {
            let body = &mut order.body;
            if body.sent == OrderSent::NotYet {
                (body.sent, body.note) = (OrderSent::Never, Some(CLOSED.to_owned()));
            } else {
                body.note = Some(ORDER_CLOSED.to_owned());
            }
            *order = put(changes, ORDER, order.id, &order.body)?;
        }
        Ok(Self {
            id,
            record: printer.body,
            contact: Contact::Connecting,
            abilities: Abilities::default(),
            safety: 0,
            prints,
            orders,
            elsewhere: load(changes, ELSEWHERE, id)?,
            care: load(changes, CARE, id)?,
            agreed: BTreeMap::new(),
        })
    }

    fn model(&self) -> &'static str {
        match self.record.kind {
            Kind::Simulator => simulator::MODEL,
            Kind::P2s(_) => report::MODEL,
        }
    }

    pub fn save_record(&mut self, store: &Store, record: PrinterRecord) -> Result<()> {
        store.save(|changes| changes.set_record(PRINTER, self.id, &record))?;
        self.record = record;
        Ok(())
    }

    fn set_print(
        &mut self,
        store: &Store,
        id: RecordId,
        how: impl FnOnce(&mut PrintRecord),
    ) -> Result<()> {
        Ok(change(store, &mut self.prints, PRINT, id, how)?)
    }

    /// The news, if it's new enough to go by.
    pub fn fresh(&self, now: f64) -> Option<&Look> {
        match &self.contact {
            Contact::Ready(look) if (0.0..=FRESH).contains(&(now - look.at)) => Some(look),
            _ => None,
        }
    }

    /// The same, or why there's none. What the printer is doing has to be known too.
    fn look(&self, now: f64) -> Result<(&Look, Doing)> {
        match &self.contact {
            Contact::Connecting => Err(Obstacle::Connecting),
            Contact::Lost(trouble) | Contact::Refused(trouble) => Err(Obstacle::Lost(*trouble)),
            Contact::Ready(_) => {
                let look = self.fresh(now).ok_or(Obstacle::Old)?;
                Ok((look, look.doing.ok_or(Obstacle::Doing)?))
            }
        }
    }

    /// Reaches the printer in another way from now on. Nothing that was seen before counts.
    pub fn set_address(&mut self, store: &Store, address: Address) -> Result<()> {
        let mut record = self.record.clone();
        record.kind = Kind::P2s(address);
        record.connection += 1;
        self.save_record(store, record)?;
        (self.contact, self.abilities) = (Contact::Connecting, Abilities::default());
        self.safety += 1;
        Ok(())
    }

    /// Takes in what the printer tells now. Returns whether there's anything new to show.
    pub fn take(
        &mut self,
        store: &Store,
        mut contact: Contact,
        abilities: Abilities,
        now: f64,
        ended: &Ended,
    ) -> std::result::Result<bool, Error> {
        if let Contact::Ready(look) = &contact
            && (look.serial != self.record.serial || look.model != self.model())
        {
            contact = Contact::Refused(Trouble::Identity);
        }
        let gap = match (&self.contact, &contact) {
            (Contact::Ready(before), Contact::Ready(after)) => after.at - before.at > FRESH,
            _ => false,
        };
        if gap || essence(&self.contact) != essence(&contact) || self.abilities != abilities {
            self.safety += 1;
        }
        let shown = |contact: &Contact| match contact {
            Contact::Ready(look) => Contact::Ready(Box::new(Look {
                at: 0.0,
                ..(**look).clone()
            })),
            other => other.clone(),
        };
        let mut news = shown(&self.contact) != shown(&contact) || self.abilities != abilities;
        (self.contact, self.abilities) = (contact, abilities);
        if let Some(look) = self.fresh(now).cloned() {
            news |= self.compare(store, &look)?;
            news |= self.recognize(store, &look, ended)?;
        }
        news |= self.give_up(store, now)?;
        Ok(news)
    }

    /// Notices other spools, and forgets what somebody filled in if the printer says otherwise.
    fn compare(&mut self, store: &Store, look: &Look) -> std::result::Result<bool, Error> {
        let mut record = self.record.clone();
        if look.all_trays {
            let mut trays = look.trays.clone();
            trays.sort();
            if record.spools.trays.as_ref() != Some(&trays) {
                record.spools = Spools {
                    revision: record.spools.revision + 1,
                    trays: Some(trays),
                };
                record.facts.spools.clear();
            }
        }
        let facts = &mut record.facts;
        let others = facts.connection != record.connection || facts.firmware != look.firmware;
        if others {
            (facts.nozzle, facts.plate) = (None, None);
            facts.spools.clear();
        }
        let differs = |told: Option<f64>, filled: Option<f64>| told.is_some() && told != filled;
        if differs(look.nozzle, facts.nozzle) {
            facts.nozzle = None;
        }
        if look.plate.is_some() && look.plate != facts.plate {
            facts.plate = None;
        }
        if record.facts != self.record.facts {
            record.facts.revision += 1;
        }
        if record == self.record {
            return Ok(false);
        }
        store.save(|changes| changes.set_record(PRINTER, self.id, &record))?;
        self.record = record;
        Ok(true)
    }

    /// Finds out what became of prints and orders. Only a job that's surely the same one counts.
    fn recognize(
        &mut self,
        store: &Store,
        look: &Look,
        ended: &Ended,
    ) -> std::result::Result<bool, Error> {
        let ended = (self.id, ended);
        let Some(doing) = look.doing else {
            return Ok(false);
        };
        let job = look.job.as_ref();
        if job.is_some_and(|job| !job.sure) {
            return Ok(false);
        }
        let mut news = false;
        // Something else is on the printer now, or nothing.
        let gone = |known: Option<&str>, seen: &Seen| {
            let here = match job {
                Some(job) => known == Some(&job.id[..]),
                None => doing != Doing::Idle,
            };
            seen.doing.is_busy() && !seen.lost && look.at > seen.at && !here
        };
        let lost = self.prints.values().filter(|print| {
            let seen = print.body.seen.as_ref();
            seen.is_some_and(|seen| gone(print.body.job.as_deref(), seen))
        });
        let lost: Vec<_> = lost.map(|print| print.id).collect();
        for id in lost {
            news = true;
            change_seen(store, &mut self.prints, ended, id, |print| {
                if let Some(seen) = &mut print.seen {
                    seen.lost = true;
                }
            })?;
        }
        let lost = self.elsewhere.values();
        let lost = lost.filter(|print| gone(Some(&print.body.job), &print.body.seen));
        let lost: Vec<_> = lost.map(|print| print.id).collect();
        for id in lost {
            news = true;
            change(store, &mut self.elsewhere, ELSEWHERE, id, |print| {
                print.seen.lost = true;
            })?;
        }

        let there = doing.is_busy() || doing.has_ended();
        if let Some(job) = job.filter(|_| there) {
            let seen = Seen {
                doing,
                at: look.at,
                lost: false,
                percent: look.percent,
            };
            let ours = self.prints.values().find(|print| {
                let PrintRecord { sha256, stage, .. } = &print.body;
                let mark = Mark {
                    print: print.id.0,
                    file: sha256.clone(),
                };
                let ordered = print.body.ordered.is_some_and(|ordered| look.at >= ordered);
                let open = !matches!(stage, Stage::Waiting | Stage::TakenOut | Stage::NotSent);
                print.body.job.as_ref() == Some(&job.id)
                    && job.mark.as_ref() == Some(&mark)
                    && ordered
                    && open
            });
            if let Some(ours) = ours {
                let same = ours.body.seen.is_some_and(|s| s.doing == doing && !s.lost);
                let id = ours.id;
                if !same {
                    news = true;
                    change_seen(store, &mut self.prints, ended, id, |print| {
                        (print.stage, print.seen, print.note) = (Stage::Seen, Some(seen), None);
                    })?;
                }
            } else {
                let known = self
                    .elsewhere
                    .values()
                    .find(|print| print.body.job == job.id);
                let known = known.map(|print| (print.id, print.body.seen));
                match known {
                    Some((_, before)) if before.doing == doing && !before.lost => {}
                    Some((id, _)) => {
                        news = true;
                        change(store, &mut self.elsewhere, ELSEWHERE, id, |print| {
                            print.seen = seen;
                        })?;
                    }
                    None => {
                        news = true;
                        let print = ElsewhereRecord {
                            job: job.id.clone(),
                            seen,
                            result: None,
                        };
                        add(store, &mut self.elsewhere, ELSEWHERE, self.id, &print)?;
                    }
                }
            }
        }

        let order = self.orders.values().find(|order| order.body.is_under_way());
        let order = order.filter(|o| o.body.ordered.is_some_and(|ordered| look.at >= ordered));
        let Some(order) = order else {
            return Ok(news);
        };
        let outcome = match job {
            Some(job) if job.id != order.body.job => Some(Outcome::Replaced),
            Some(_) if doing == order.body.action.leads_to() => Some(Outcome::Done),
            Some(_) if doing.has_ended() => Some(Outcome::Ended),
            None if doing == Doing::Idle => Some(Outcome::Ended),
            _ => None,
        };
        if let Some(outcome) = outcome {
            let id = order.id;
            news = true;
            change(store, &mut self.orders, ORDER, id, |order| {
                (order.outcome, order.note) = (Some(outcome), None);
            })?;
        }
        Ok(news)
    }

    /// Says that something is unclear once the printer had enough time to show it.
    fn give_up(&mut self, store: &Store, now: f64) -> std::result::Result<bool, Error> {
        let mut news = false;
        let late = |until: f64| until <= now;
        let print = self.prints.values().find(|print| {
            matches!(print.body.stage, Stage::Starting | Stage::Accepted)
                && print.body.until.is_some_and(late)
        });
        if let Some(id) = print.map(|print| print.id) {
            news = true;
            change(store, &mut self.prints, PRINT, id, |print| {
                (print.stage, print.note) = (Stage::Unclear, Some(NO_SIGN.to_owned()));
            })?;
        }
        let order = self.orders.values().find(|order| {
            let order = &order.body;
            order.is_under_way()
                && order.ordered.is_some()
                && order.note.is_none()
                && late(order.until)
        });
        if let Some(id) = order.map(|order| order.id) {
            news = true;
            change(store, &mut self.orders, ORDER, id, |order| {
                order.note = Some(ORDER_NO_SIGN.to_owned());
            })?;
        }
        Ok(news)
    }

    /// The facts that somebody filled in, as long as they're about this printer the way it is.
    pub fn facts(&self, look: &Look) -> Option<&Facts> {
        let facts = &self.record.facts;
        let same = facts.connection == self.record.connection && facts.firmware == look.firmware;
        same.then_some(facts)
    }

    pub fn nozzle(&self, look: &Look) -> Option<f64> {
        look.nozzle.or_else(|| self.facts(look)?.nozzle)
    }

    pub fn plate<'a>(&'a self, look: &'a Look) -> Option<&'a str> {
        let filled = || self.facts(look)?.plate.as_deref();
        look.plate.as_deref().or_else(filled)
    }

    /// What's on the spool there: what somebody checked, or else what the printer says.
    pub fn material<'a>(&'a self, look: &'a Look, place: &Place) -> Option<&'a str> {
        let checked = self.facts(look).map(|facts| &facts.spools[..]);
        let checked = checked.unwrap_or_default();
        let checked = checked.iter().find(|spool| spool.place == *place);
        let told = || {
            let tray = look.trays.iter().find(|tray| tray.place == *place)?;
            tray.material.as_deref()
        };
        checked.map(|spool| &spool.material[..]).or_else(told)
    }

    /// The care that isn't over.
    pub fn open_care(&self) -> Option<&Record<CareRecord>> {
        let mut care = self.care.values();
        care.find(|care| care.body.step != CareStep::Over)
    }

    /// What keeps everything else waiting. `but` may be under way.
    fn holds(&self, but: Option<RecordId>) -> Vec<Obstacle> {
        let mut found = Vec::new();
        if self.record.held {
            found.push(Obstacle::Restored);
        }
        if self.open_care().is_some() {
            found.push(Obstacle::Care);
        }
        let mut prints = self.prints.values();
        let print = prints.find(|p| p.body.stage.is_under_way() && Some(p.id) != but);
        if let Some(print) = print {
            found.push(match print.body.stage {
                Stage::Sending | Stage::Sent => Obstacle::OtherPrint,
                _ => Obstacle::Unclear,
            });
        }
        let mut orders = self.orders.values();
        if orders.any(|order| order.body.is_under_way() && Some(order.id) != but) {
            found.push(Obstacle::OtherOrder);
        }
        found
    }

    /// Whether the chosen spools are still there and have the right materials.
    fn spools_for(&self, look: &Look, print: &PrintRecord) -> Vec<Obstacle> {
        if !look.all_trays {
            return vec![Obstacle::SpoolsUnknown];
        }
        if print.spools != self.record.spools.revision {
            return vec![Obstacle::SpoolsChanged];
        }
        let mut found = Vec::new();
        for (number, needs) in print.materials.iter().enumerate() {
            let Some(place) = print.trays.get(number) else {
                found.push(Obstacle::NoSpool {
                    material: needs.clone(),
                });
                continue;
            };
            let has = self.material(look, place);
            if has != Some(needs) {
                found.push(Obstacle::Spool {
                    place: place.clone(),
                    needs: needs.clone(),
                    has: has.map(str::to_owned),
                });
            }
        }
        found
    }

    /// Everything that keeps this print from starting now. `sent` says that the printer has its file.
    pub fn in_the_way(
        &self,
        print: &PrintRecord,
        but: Option<RecordId>,
        sent: bool,
        now: f64,
    ) -> Vec<Obstacle> {
        let mut found = self.holds(but);
        let (look, doing) = match self.look(now) {
            Ok(look) => look,
            Err(obstacle) => {
                found.push(obstacle);
                return found;
            }
        };
        if !self.abilities.print {
            found.push(Obstacle::CannotPrint);
            return found;
        }
        if doing.is_busy() {
            found.push(Obstacle::Busy);
        } else if !look.takes_files || !look.takes_orders {
            found.push(Obstacle::TakesNothing);
        }
        let nozzle = self.nozzle(look);
        if nozzle != Some(print.nozzle) {
            found.push(Obstacle::Nozzle {
                needs: print.nozzle,
                has: nozzle,
            });
        }
        let plate = self.plate(look);
        if plate != Some(&print.plate) {
            found.push(Obstacle::Plate {
                needs: print.plate.clone(),
                has: plate.map(str::to_owned),
            });
        }
        found.extend(self.spools_for(look, print));
        if !sent && look.free.is_some_and(|free| free < print.size) {
            found.push(Obstacle::Full);
        }
        found
    }

    pub fn basis(&self) -> Basis {
        let firmware = match &self.contact {
            Contact::Ready(look) => look.firmware.clone(),
            _ => None,
        };
        Basis {
            safety: self.safety,
            connection: self.record.connection,
            facts: self.record.facts.revision,
            spools: self.record.spools.revision,
            firmware,
            abilities: self.abilities,
        }
    }

    // The queue.

    pub fn waiting(&self) -> Vec<&Record<PrintRecord>> {
        let prints = self.prints.values();
        let mut waiting: Vec<_> = prints.filter(|p| p.body.stage == Stage::Waiting).collect();
        waiting.sort_by_key(|print| (print.body.turn, print.id));
        waiting
    }

    /// Checks a choice of spools, for a print that's about to be queued.
    pub fn check_choice(&self, print: &PrintRecord, now: f64) -> Vec<Obstacle> {
        match self.look(now) {
            Ok(_) if !self.abilities.print => vec![Obstacle::CannotPrint],
            Ok((look, _)) => self.spools_for(look, print),
            Err(obstacle) => vec![obstacle],
        }
    }

    pub fn queue(&mut self, store: &Store, mut print: PrintRecord) -> Result<RecordId> {
        let last = self.waiting().last().map_or(0, |print| print.body.turn);
        (print.stage, print.turn) = (Stage::Waiting, last + 1);
        Ok(add(store, &mut self.prints, PRINT, self.id, &print)?)
    }

    fn waiting_print(&self, id: RecordId) -> Result<&Record<PrintRecord>> {
        let print = self.prints.get(&id).ok_or(Obstacle::NotWaiting)?;
        let waiting = print.body.stage == Stage::Waiting;
        waiting.then_some(print).ok_or(Obstacle::NotWaiting)
    }

    /// Moves a print up or down by one.
    pub fn move_in_queue(&mut self, store: &Store, id: RecordId, down: bool) -> Result<()> {
        self.waiting_print(id)?;
        let mut order: Vec<_> = self.waiting().iter().map(|print| print.id).collect();
        let position = order.iter().position(|other| *other == id);
        let position = position.ok_or(Obstacle::NotWaiting)?;
        let other = if down {
            position + 1
        } else {
            position.wrapping_sub(1)
        };
        if other >= order.len() {
            return Ok(());
        }
        order.swap(position, other);
        let mut changed = Vec::new();
        for (turn, id) in (1..).zip(order) {
            let mut print = self.prints[&id].clone();
            if print.body.turn != turn {
                print.body.turn = turn;
                changed.push(print);
            }
        }
        let saved = store.save(|changes| {
            let saved = changed.iter().map(|p| put(changes, PRINT, p.id, &p.body));
            saved.collect::<std::result::Result<Vec<_>, _>>()
        })?;
        self.prints
            .extend(saved.into_iter().map(|print| (print.id, print)));
        Ok(())
    }

    pub fn take_out(&mut self, store: &Store, id: RecordId) -> Result<()> {
        self.waiting_print(id)?;
        self.set_print(store, id, |print| print.stage = Stage::TakenOut)
    }

    /// Other spools for a print that's still waiting.
    pub fn choose_spools(
        &mut self,
        store: &Store,
        id: RecordId,
        trays: Vec<Place>,
        now: f64,
    ) -> std::result::Result<(), Vec<Obstacle>> {
        let print = self.waiting_print(id).map_err(|obstacle| vec![obstacle])?;
        let mut print = print.body.clone();
        (print.trays, print.spools) = (trays, self.record.spools.revision);
        let wrong = self.check_choice(&print, now);
        if !wrong.is_empty() {
            return Err(wrong);
        }
        self.set_print(store, id, |old| *old = print)
            .map_err(|obstacle| vec![obstacle])
    }

    // Starting a print.

    /// The user wants this print to start. `basis` is what they saw when they said that the plate is
    /// clear and the spools are right.
    pub fn accept(
        &mut self,
        store: &Store,
        id: RecordId,
        basis: &Basis,
        job: String,
        now: f64,
    ) -> std::result::Result<(), Vec<Obstacle>> {
        let print = self.waiting_print(id).map_err(|obstacle| vec![obstacle])?;
        let mut wrong = self.in_the_way(&print.body, None, false, now);
        if wrong.is_empty() && self.basis() != *basis {
            wrong.push(Obstacle::Changed);
        }
        if !wrong.is_empty() {
            return Err(wrong);
        }
        self.set_print(store, id, |print| {
            print.stage = Stage::Sending;
            (print.job, print.until) = (Some(job), Some(now + START_WITHIN));
        })
        .map_err(|obstacle| vec![obstacle])?;
        self.agreed.insert(id, basis.clone());
        Ok(())
    }

    /// The print whose file has to be sent.
    pub fn to_send(&self) -> Option<&Record<PrintRecord>> {
        self.prints
            .values()
            .find(|print| print.body.stage == Stage::Sending)
    }

    /// Whether a print may go one step further. Checked before its file is sent, and again before it's
    /// started.
    pub fn may_go_on(&self, id: RecordId, from: Stage, now: f64) -> Result<PrintRecord> {
        let print = self.prints.get(&id).map(|print| print.body.clone());
        let print = print.filter(|print| print.stage == from && print.ordered.is_none());
        let print = print.ok_or(Obstacle::NotWaiting)?;
        let in_time = print
            .until
            .is_some_and(|until| (until - START_WITHIN..until).contains(&now));
        if !in_time {
            return Err(Obstacle::TooLate);
        }
        let wrong = self.in_the_way(&print, Some(id), from == Stage::Sent, now);
        if let Some(wrong) = wrong.into_iter().next() {
            return Err(wrong);
        }
        if self.agreed.get(&id) != Some(&self.basis()) {
            return Err(Obstacle::Changed);
        }
        Ok(print)
    }

    pub fn arrived(&mut self, store: &Store, id: RecordId, receipt: Receipt) -> Result<()> {
        self.set_print(store, id, |print| {
            (print.stage, print.receipt) = (Stage::Sent, Some(receipt));
        })
    }

    /// Notes that the order to start is about to be sent. Only once that's saved it may be.
    pub fn about_to_start(&mut self, store: &Store, id: RecordId, now: f64) -> Result<()> {
        self.set_print(store, id, |print| {
            (print.stage, print.ordered) = (Stage::Starting, Some(now));
        })
    }

    /// Nothing was sent, for sure.
    pub fn not_sent(&mut self, store: &Store, id: RecordId, why: &Obstacle) {
        self.agreed.remove(&id);
        let how = |print: &mut PrintRecord| {
            (print.stage, print.note) = (Stage::NotSent, Some(why.to_string()));
            print.ordered = None;
        };
        if self.set_print(store, id, how).is_err()
            && let Some(print) = self.prints.get_mut(&id)
        {
            // It couldn't be saved. The next start finds it unfinished and says the same.
            how(&mut print.body);
        }
    }

    pub fn answered(&mut self, store: &Store, id: RecordId, answer: Answer) {
        self.agreed.remove(&id);
        let how = |print: &mut PrintRecord| {
            // The printer may have shown it already.
            if print.stage == Stage::Starting {
                (print.stage, print.note) = match answer {
                    Answer::Received => (Stage::Accepted, None),
                    Answer::Lost => (Stage::Unclear, Some(NO_ANSWER.to_owned())),
                };
            }
        };
        if self.set_print(store, id, how).is_err()
            && let Some(print) = self.prints.get_mut(&id)
        {
            how(&mut print.body);
        }
    }

    /// The user looked at the printer, and this print hasn't started.
    pub fn did_not_start(&mut self, store: &Store, id: RecordId, now: f64) -> Result<()> {
        let print = self.prints.get(&id).ok_or(Obstacle::NothingToSettle)?;
        if !matches!(print.body.stage, Stage::Unclear | Stage::Accepted) {
            return Err(Obstacle::NothingToSettle);
        }
        let (_, doing) = self.look(now)?;
        if doing.is_busy() {
            return Err(Obstacle::Busy);
        }
        self.set_print(store, id, |print| {
            (print.stage, print.note) = (Stage::NotStarted, None);
        })
    }

    // Pausing, going on and stopping.

    fn may_order(
        &self,
        action: Action,
        job: &str,
        expected: Doing,
        but: Option<RecordId>,
        now: f64,
    ) -> Result<()> {
        if let Some(hold) = self.holds(but).into_iter().next() {
            return Err(hold);
        }
        let (look, doing) = self.look(now)?;
        let can = match action {
            Action::Pause => self.abilities.pause,
            Action::Resume => self.abilities.resume,
            Action::Stop => self.abilities.stop,
        };
        if !can {
            return Err(Obstacle::CannotDoThat);
        }
        if !look.takes_orders {
            return Err(Obstacle::TakesNothing);
        }
        let same = look
            .job
            .as_ref()
            .is_some_and(|there| there.sure && there.id == job);
        if !same || doing != expected {
            return Err(Obstacle::OtherJob);
        }
        if action.fits(doing) {
            Ok(())
        } else {
            Err(Obstacle::NotNow)
        }
    }

    /// The user wants this for the job they see, while it's doing what they see.
    pub fn order(
        &mut self,
        store: &Store,
        action: Action,
        job: &str,
        doing: Doing,
        now: f64,
    ) -> Result<RecordId> {
        self.may_order(action, job, doing, None, now)?;
        let order = OrderRecord {
            action,
            job: job.to_owned(),
            doing,
            until: now + ORDER_WITHIN,
            sent: OrderSent::NotYet,
            ordered: None,
            outcome: None,
            note: None,
        };
        let id = add(store, &mut self.orders, ORDER, self.id, &order)?;
        self.agreed.insert(id, self.basis());
        Ok(id)
    }

    /// The order that has to be sent.
    pub fn to_order(&self) -> Option<RecordId> {
        let mut orders = self.orders.values();
        let order = orders.find(|order| order.body.sent == OrderSent::NotYet)?;
        Some(order.id)
    }

    /// Notes that an order is about to be sent. Only once that's saved it may be.
    pub fn about_to_order(&mut self, store: &Store, id: RecordId, now: f64) -> Result<OrderRecord> {
        let order = self.orders.get(&id).ok_or(Obstacle::NotNow)?.body.clone();
        if !(order.until - ORDER_WITHIN..order.until).contains(&now) {
            return Err(Obstacle::TooLate);
        }
        self.may_order(order.action, &order.job, order.doing, Some(id), now)?;
        if self.agreed.get(&id) != Some(&self.basis()) {
            return Err(Obstacle::Changed);
        }
        change(store, &mut self.orders, ORDER, id, |order| {
            (order.sent, order.ordered) = (OrderSent::Maybe, Some(now));
        })?;
        Ok(order)
    }

    pub fn order_ended(
        &mut self,
        store: &Store,
        id: RecordId,
        sent: std::result::Result<Answer, Obstacle>,
    ) {
        self.agreed.remove(&id);
        let how = |order: &mut OrderRecord| match &sent {
            Ok(Answer::Received) => order.sent = OrderSent::Received,
            Ok(Answer::Lost) => order.note = Some(ORDER_NO_ANSWER.to_owned()),
            Err(why) => {
                (order.sent, order.ordered) = (OrderSent::Never, None);
                order.note = Some(why.to_string());
            }
        };
        if change(store, &mut self.orders, ORDER, id, how).is_err()
            && let Some(order) = self.orders.get_mut(&id)
        {
            how(&mut order.body);
        }
    }

    /// The user looked at the printer and sorted out what became of an order.
    pub fn looked_at_order(&mut self, store: &Store, id: RecordId, now: f64) -> Result<()> {
        let order = self.orders.get(&id).ok_or(Obstacle::NothingToSettle)?;
        if !order.body.is_under_way() || order.body.ordered.is_none() {
            return Err(Obstacle::NothingToSettle);
        }
        self.look(now)?;
        change(store, &mut self.orders, ORDER, id, |order| {
            order.outcome = Some(Outcome::LookedAt);
        })?;
        Ok(())
    }

    // What somebody checks in person.

    /// Takes over what the user saw on the printer. It can't overrule what the printer says.
    pub fn check_in_person(
        &mut self,
        store: &Store,
        nozzle: Option<f64>,
        plate: Option<String>,
        mut spools: Vec<CheckedSpool>,
        basis: &Basis,
        now: f64,
    ) -> Result<()> {
        if let Some(hold) = self.holds(None).into_iter().next() {
            return Err(hold);
        }
        let (look, doing) = self.look(now)?;
        if doing.is_busy() {
            return Err(Obstacle::Busy);
        }
        if self.basis() != *basis {
            return Err(Obstacle::Changed);
        }
        let differs = |told: Option<f64>| told.is_some() && nozzle.is_some() && told != nozzle;
        let other_plate = look.plate.is_some() && plate.is_some() && look.plate != plate;
        if differs(look.nozzle) || other_plate {
            return Err(Obstacle::Contradiction);
        }
        if !spools.is_empty() && !look.all_trays {
            return Err(Obstacle::SpoolsUnknown);
        }
        spools.sort_by(|a, b| a.place.cmp(&b.place));
        let twice = spools.windows(2).any(|pair| pair[0].place == pair[1].place);
        for spool in &mut spools {
            spool.material = spool.material.trim().to_uppercase();
            let tray = look.trays.iter().find(|tray| tray.place == spool.place);
            let known = tray.is_some_and(|tray: &Tray| {
                let agrees = |told: &String| *told == spool.material;
                tray.spool.is_some() && tray.material.as_ref().is_none_or(agrees)
            });
            let sensible = spool
                .grams
                .is_none_or(|grams| (0.0..=10_000.0).contains(&grams));
            if twice || !known || !sensible || spool.material.is_empty() {
                return Err(Obstacle::NotASpool);
            }
        }
        let mut record = self.record.clone();
        if record.facts.spools != spools {
            record.spools.revision += 1;
        }
        let facts = Facts {
            revision: record.facts.revision + 1,
            nozzle,
            plate,
            spools,
            connection: record.connection,
            firmware: look.firmware.clone(),
        };
        record.facts = facts;
        self.save_record(store, record)
    }

    // Looking after the printer.

    /// Puts everything on hold and starts with the first step.
    pub fn begin_care(&mut self, store: &Store, now: f64) -> Result<()> {
        if let Some(hold) = self.holds(None).into_iter().next() {
            return Err(hold);
        }
        let (look, doing) = self.look(now)?;
        if doing.is_busy() {
            return Err(Obstacle::Busy);
        }
        let firmware = look.firmware.clone().ok_or(Obstacle::FirmwareUnknown)?;
        let care = CareRecord {
            step: CareStep::GoOnline,
            firmware_before: firmware,
            printed_before: self.abilities.print,
            problem: None,
            checked: false,
        };
        add(store, &mut self.care, CARE, self.id, &care)?;
        // Nothing that was agreed on before counts afterwards.
        self.safety += 1;
        Ok(())
    }

    /// The step that the user sees is done, or should be checked again.
    pub fn go_on_with_care(&mut self, store: &Store, done: CareStep, now: f64) -> Result<()> {
        let care = self.open_care().ok_or(Obstacle::NotNow)?;
        let (id, before) = (care.id, care.body.clone());
        if before.step != done {
            return Err(Obstacle::NotNow);
        }
        let next = match done {
            CareStep::GoOnline => CareStep::Update,
            CareStep::Update => CareStep::GoOffline,
            CareStep::GoOffline => CareStep::Check,
            CareStep::Check => {
                let problem = self.care_problem(&before, now);
                // The first good check shows what's there. The next one ends it.
                let over = problem.is_none() && before.checked;
                change(store, &mut self.care, CARE, id, |care| {
                    care.checked = problem.is_none();
                    care.problem = problem.map(|problem| problem.to_string());
                    if over {
                        care.step = CareStep::Over;
                    }
                })?;
                self.safety += u64::from(over);
                return Ok(());
            }
            CareStep::Over => return Err(Obstacle::NotNow),
        };
        change(store, &mut self.care, CARE, id, |care| care.step = next)?;
        Ok(())
    }

    /// What's still wrong with the printer after its care.
    fn care_problem(&self, care: &CareRecord, now: f64) -> Option<Obstacle> {
        let mut holds = self.holds(None).into_iter();
        if let Some(hold) = holds.find(|hold| *hold != Obstacle::Care) {
            return Some(hold);
        }
        let (look, doing) = match self.look(now) {
            Ok(look) => look,
            Err(obstacle) => return Some(obstacle),
        };
        if doing.is_busy() {
            return Some(Obstacle::Busy);
        }
        let Some(firmware) = &look.firmware else {
            return Some(Obstacle::FirmwareUnknown);
        };
        let Abilities {
            print,
            pause,
            resume,
            stop,
            ..
        } = self.abilities;
        // Studio only watches some printers. They have nothing else to come back.
        if !care.printed_before {
            return None;
        }
        if !(print && pause && resume && stop) {
            return Some(Obstacle::FirmwareNew(firmware.clone()));
        }
        let back = look.all_trays && look.takes_files && look.takes_orders;
        (!back).then_some(Obstacle::TakesNothing)
    }

    /// After a backup was restored, the user looked at the printer.
    pub fn release(&mut self, store: &Store, now: f64) -> Result<()> {
        if !self.record.held {
            return Ok(());
        }
        let holds = self.holds(None).into_iter();
        let mut others = holds.filter(|hold| !matches!(hold, Obstacle::Restored | Obstacle::Care));
        if let Some(hold) = others.next() {
            return Err(hold);
        }
        let (look, doing) = self.look(now)?;
        if doing.is_busy() {
            return Err(Obstacle::Busy);
        }
        if look.firmware.is_none() {
            return Err(Obstacle::FirmwareUnknown);
        }
        let mut record = self.record.clone();
        record.held = false;
        self.save_record(store, record)
    }
}
