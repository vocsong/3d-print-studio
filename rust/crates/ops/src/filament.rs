//! The user's spools of filament, and what prints took from them. The printer doesn't weigh them, so
//! all of this goes by the slicer's estimates and by what the user fills in.

use crate::refuse;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use studio_core::{Changes, Error, JobId, Owned, Record, RecordId, Store};
use studio_printer::{
    link::{Doing, Tray},
    records::{Kind, PRINTER, PrintRecord, PrinterRecord},
};
use studio_slicer::{SliceRequest, Summary, slice_request, slice_result};

const SPOOL: &str = "spool";
const USED: &str = "used-filament";
const PRICES: &str = "costs";
pub const MOST_GRAMS: f64 = 10_000.0;
pub const MOST_MONEY: f64 = 10_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spool {
    /// What the user calls it, such as "Black from the sale".
    pub name: String,
    /// In capitals, as printers say it, such as `PLA`.
    pub material: String,
    pub colour: [u8; 3],
    /// How much filament was on it when it was new, and how much is left.
    pub grams: f64,
    pub left: f64,
    /// What all of it cost. 0 means that it isn't filled in.
    pub price: f64,
    /// The place in a printer that it's in.
    pub loaded: Option<Loaded>,
    /// It's used up. It stays, because prints were made with it.
    pub empty: bool,
}

/// A place in a printer, and what the printer said about it when the user put the spool there. If it
/// says something else now, somebody put another spool there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loaded {
    pub printer: i64,
    pub tray: Tray,
}

impl Spool {
    /// For a kilogram, if the user filled in what it cost.
    fn kilo(&self) -> Option<f64> {
        (self.price > 0.0 && self.grams > 0.0).then(|| self.price / self.grams * 1000.0)
    }

    pub fn is_in(&self, printer: RecordId, tray: &Tray) -> bool {
        let here = |loaded: &Loaded| loaded.printer == printer.0 && loaded.tray == *tray;
        !self.empty && self.loaded.as_ref().is_some_and(here)
    }

    fn check(&self) -> Result<(), Error> {
        let good = |number: f64, most: f64| (0.0..=most).contains(&number);
        if self.name.trim().is_empty() || self.name.chars().count() > 100 {
            return Err(refuse("Give the spool a name of up to 100 letters."));
        }
        if self.material.trim().is_empty() || self.material.chars().count() > 40 {
            return Err(refuse("Say which material it is."));
        }
        if !good(self.grams, MOST_GRAMS) || self.grams < 1.0 || !good(self.left, MOST_GRAMS) {
            return Err(refuse("A spool has between 1 and 10,000 grams."));
        }
        if !good(self.price, MOST_MONEY) {
            return Err(refuse("That price can't be right."));
        }
        Ok(())
    }
}

/// What the user pays. 0 means that it isn't filled in.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prices {
    /// For a kilogram of each material, for spools without a price of their own.
    pub filament: BTreeMap<String, f64>,
    /// For a kilowatt-hour.
    pub electricity: f64,
    /// What the printer uses on average, in watts.
    pub power: f64,
}

impl Prices {
    pub fn load(store: &Store) -> Result<Self, Error> {
        Ok(store.setting(PRICES)?.unwrap_or_default())
    }

    pub fn save(&self, changes: &Changes<'_>) -> Result<(), Error> {
        changes.save_setting(PRICES, self)
    }

    /// Of the filament and of the electricity. `kilo` is what the spool cost, if that's known.
    pub fn of(
        &self,
        material: &str,
        kilo: Option<f64>,
        grams: f64,
        seconds: f64,
    ) -> [Option<f64>; 2] {
        let usual = self.filament.get(material).copied();
        let kilo = kilo.or(usual.filter(|price| *price > 0.0));
        let filament = kilo.map(|price| price * grams / 1000.0);
        let known = self.electricity > 0.0 && self.power > 0.0;
        let hours = seconds / 3600.0;
        let electricity = known.then(|| hours * self.power / 1000.0 * self.electricity);
        [filament, electricity]
    }
}

/// What a print took, by the prices of that day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Used {
    /// What was printed, such as "Plate 1 of Lamp".
    pub name: String,
    pub material: String,
    pub grams: f64,
    pub seconds: f64,
    /// When it ended, in seconds since 1970.
    pub at: f64,
    /// The spool, if it was known.
    pub spool: Option<i64>,
    /// `None` if there was no price.
    pub filament: Option<f64>,
    pub electricity: Option<f64>,
    /// The user said that it was printed, because no printer did.
    pub by_hand: bool,
    /// Only the simulator printed it, so this is what it would have taken. It doesn't count.
    pub simulated: bool,
}

impl Used {
    /// What's known of it. `None` if nothing is.
    pub fn money(&self) -> Option<f64> {
        match (self.filament, self.electricity) {
            (None, None) => None,
            (filament, electricity) => {
                Some(filament.unwrap_or_default() + electricity.unwrap_or_default())
            }
        }
    }
}

/// The user's spools, the oldest first.
pub fn spools(store: &Store) -> Result<Vec<Record<Spool>>, Error> {
    store.records(SPOOL, None)
}

/// Adds a spool, or changes one. `before` is that one as the user saw it.
pub fn save_spool(
    changes: &Changes<'_>,
    before: Option<&Record<Spool>>,
    spool: &Spool,
) -> Result<RecordId, Error> {
    spool.check()?;
    let mut spool = spool.clone();
    let id = before.map(|before| before.id);
    if let Some(before) = before
        && spool.left == before.body.left
    {
        // A print may have taken some of it since then. If the user says what's left, that counts.
        spool.left = changes.record::<Spool>(SPOOL, before.id)?.body.left;
    }
    spool.name = spool.name.trim().to_owned();
    spool.material = spool.material.trim().to_uppercase();
    if spool.empty {
        spool.loaded = None;
    }
    if let Some(loaded) = &spool.loaded {
        // There's only room for one.
        for mut other in changes.records::<Spool>(SPOOL, None)? {
            let there = other.body.loaded.as_ref();
            let there = there.is_some_and(|other| {
                (other.printer, &other.tray.place) == (loaded.printer, &loaded.tray.place)
            });
            if there && Some(other.id) != id {
                other.body.loaded = None;
                changes.set_record(SPOOL, other.id, &other.body)?;
            }
        }
    }
    match id {
        Some(id) => changes.set_record(SPOOL, id, &spool).map(|()| id),
        None => changes.add_record(SPOOL, None, &spool),
    }
}

/// For one that was added by mistake. What was printed with it keeps its costs.
pub fn delete_spool(changes: &Changes<'_>, id: RecordId) -> Result<(), Error> {
    changes.delete_record(SPOOL, id)
}

/// Everything that prints took, with the print that each belongs to. The oldest first.
pub fn used(store: &Store) -> Result<Vec<Owned<Used>>, Error> {
    store.every_record(USED)
}

/// What a print is made of.
struct Taken {
    slice: JobId,
    /// How much of it was printed, from 0 to 1.
    share: f64,
    spool: Option<RecordId>,
    at: f64,
    simulated: bool,
}

fn take(changes: &Changes<'_>, owner: Option<RecordId>, taken: Taken) -> Result<(), Error> {
    let Taken {
        slice,
        share,
        spool,
        at,
        simulated,
    } = taken;
    let job = changes.job(slice)?;
    let (SliceRequest { name, .. }, slice) = (slice_request(&job)?, slice_result(&job)?);
    let Summary { grams, seconds, .. } = slice.summary;
    let (grams, seconds) = (grams * share, seconds * share);
    let mut spool = spool
        .map(|id| changes.record::<Spool>(SPOOL, id))
        .transpose()?;
    if let Some(spool) = spool.as_mut().filter(|_| !simulated) {
        spool.body.left = (spool.body.left - grams).max(0.0);
        changes.set_record(SPOOL, spool.id, &spool.body)?;
    }
    let prices: Prices = changes.setting(PRICES)?.unwrap_or_default();
    let kilo = spool.as_ref().and_then(|spool| spool.body.kilo());
    let material = slice.profile.material.trim().to_uppercase();
    let [filament, electricity] = prices.of(&material, kilo, grams, seconds);
    let used = Used {
        name,
        material,
        grams,
        seconds,
        at,
        spool: spool.map(|spool| spool.id.0),
        filament,
        electricity,
        by_hand: owner.is_none(),
        simulated,
    };
    changes.add_record(USED, owner, &used)?;
    Ok(())
}

/// Notes what a print took once it ended, and takes that from the spool in the printer.
pub fn print_ended(
    changes: &Changes<'_>,
    printer: RecordId,
    print: &Record<PrintRecord>,
) -> Result<(), Error> {
    let Some(seen) = print.body.seen else {
        return Ok(());
    };
    // A printer can say more than once that it ended.
    if !changes.records::<Used>(USED, Some(print.id))?.is_empty() {
        return Ok(());
    }
    let share = match (seen.doing, seen.percent) {
        // Nobody saw how it went on, and most prints go well.
        _ if seen.lost => 1.0,
        (Doing::Failed | Doing::Cancelled, Some(percent)) => (percent / 100.0).clamp(0.0, 1.0),
        _ => 1.0,
    };
    let known = changes.record::<PrinterRecord>(PRINTER, printer)?;
    let simulated = known.body.kind == Kind::Simulator;
    let known = known.body.spools.trays;
    let place = print.body.trays.first();
    let mut trays = known.iter().flatten();
    let tray = trays.find(|tray| Some(&tray.place) == place);
    let spools = changes.records::<Spool>(SPOOL, None)?;
    let spool = tray.and_then(|tray| {
        let mut spools = spools.iter();
        spools.find(|spool| spool.body.is_in(printer, tray))
    });
    let taken = Taken {
        slice: JobId(print.body.slice),
        share,
        spool: spool.map(|spool| spool.id),
        at: seen.at,
        simulated,
    };
    take(changes, Some(print.id), taken)
}

/// Notes that this slice was printed, although Studio didn't send it anywhere. `print` is a print from
/// elsewhere that it was, if a printer showed it.
pub fn printed_elsewhere(
    changes: &Changes<'_>,
    print: Option<RecordId>,
    slice: JobId,
    spool: Option<RecordId>,
    at: f64,
) -> Result<(), Error> {
    if let Some(print) = print
        && !changes.records::<Used>(USED, Some(print))?.is_empty()
    {
        return Err(refuse("Studio knows already what that print was."));
    }
    let taken = Taken {
        slice,
        share: 1.0,
        spool,
        at,
        simulated: false,
    };
    take(changes, print, taken)
}

/// Takes such a note back, and gives the filament back to its spool.
pub fn forget_used(changes: &Changes<'_>, id: RecordId) -> Result<(), Error> {
    let used = changes.record::<Used>(USED, id)?.body;
    if let Some(id) = used.spool.map(RecordId).filter(|_| !used.simulated)
        && let Ok(mut spool) = changes.record::<Spool>(SPOOL, id)
    {
        spool.body.left = (spool.body.left + used.grams).min(MOST_GRAMS);
        changes.set_record(SPOOL, id, &spool.body)?;
    }
    changes.delete_record(USED, id)
}

/// What prints took together.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Together {
    pub prints: usize,
    pub grams: f64,
    pub seconds: f64,
    pub money: f64,
    /// How many of them have no price, so that they aren't in `money`.
    pub unknown: usize,
}

impl Together {
    fn add(&mut self, used: &Used) {
        self.prints += 1;
        self.grams += used.grams;
        self.seconds += used.seconds;
        match used.money() {
            Some(money) => self.money += money,
            None => self.unknown += 1,
        }
    }
}

/// Adds up what ended at `since` or later, in seconds since 1970: all of it, and for each material.
/// What was only simulated doesn't count.
pub fn add_up<'a>(
    all: impl IntoIterator<Item = &'a Used>,
    since: f64,
) -> (Together, BTreeMap<String, Together>) {
    let (mut whole, mut each) = (Together::default(), BTreeMap::<String, Together>::new());
    let counts = |used: &&Used| used.at >= since && !used.simulated;
    for used in all.into_iter().filter(counts) {
        whole.add(used);
        each.entry(used.material.clone()).or_default().add(used);
    }
    (whole, each)
}

#[cfg(test)]
mod tests;
