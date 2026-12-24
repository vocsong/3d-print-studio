//! What prints take from spools, and what that costs.

use super::*;
use crate::project::tests::library;
use studio_printer::{
    link::Place,
    records::{Kind, PRINT, Seen, Stage},
};
use studio_slicer::{SLICE, made_up_slice, queue_slice, save_slice};

fn sliced(store: &Store) -> JobId {
    let request = SliceRequest {
        project: 1,
        revision: 1,
        plate: "1".to_owned(),
        profile: "made-up-pla".to_owned(),
        hash: String::new(),
        accepted: false,
        name: "Plate 1 of Lamp".to_owned(),
    };
    queue_slice(store, &request).unwrap();
    let job = store.run_next_job(SLICE, |_| made_up_slice(store), save_slice);
    job.unwrap().unwrap().id
}

fn summary(store: &Store, slice: JobId) -> Summary {
    slice_result(&store.job(slice).unwrap()).unwrap().summary
}

fn tray(slot: &str, spool: &str) -> Tray {
    Tray {
        place: Place {
            unit: "1".to_owned(),
            slot: slot.to_owned(),
        },
        material: Some("PLA".to_owned()),
        colour: None,
        spool: Some(spool.to_owned()),
    }
}

/// A printer with a spool in each of two places.
fn printer(store: &Store) -> RecordId {
    let address = studio_printer::records::Address {
        host: "192.168.1.20".to_owned(),
        fingerprint: "ab".repeat(32),
        secret: "printer-1".to_owned(),
    };
    printer_of(store, Kind::P2s(address))
}

fn printer_of(store: &Store, kind: Kind) -> RecordId {
    let printer = PrinterRecord {
        name: "Workshop".to_owned(),
        kind,
        serial: "01P00A12".to_owned(),
        connection: 1,
        facts: Default::default(),
        spools: studio_printer::records::Spools {
            revision: 1,
            trays: Some(vec![tray("A", "one"), tray("B", "two")]),
        },
        held: false,
        removed: false,
    };
    store
        .save(|c| c.add_record(PRINTER, None, &printer))
        .unwrap()
}

fn seen(doing: Doing, percent: Option<f64>, lost: bool) -> Seen {
    Seen {
        doing,
        at: 5000.0,
        lost,
        percent,
    }
}

/// A print from this place that's over, as the printer's side saves it.
fn end(store: &Store, printer: RecordId, slice: JobId, slot: &str, seen: Seen) -> RecordId {
    let print = PrintRecord {
        name: "Plate 1 of Lamp".to_owned(),
        slice: slice.0,
        file: 1,
        sha256: "ab".repeat(32),
        size: 3,
        materials: vec!["PLA".to_owned()],
        nozzle: 0.4,
        plate: "Textured PEI Plate".to_owned(),
        trays: vec![tray(slot, "").place],
        spools: 1,
        stage: Stage::Seen,
        note: None,
        turn: 0,
        job: None,
        until: None,
        receipt: None,
        ordered: None,
        seen: Some(seen),
        result: None,
        again: None,
    };
    let save = |changes: &Changes<'_>| {
        let id = changes.add_record(PRINT, Some(printer), &print)?;
        let print = changes.record(PRINT, id)?;
        // However often it's told.
        print_ended(changes, printer, &print)?;
        print_ended(changes, printer, &print)?;
        Ok(id)
    };
    store.save(save).unwrap()
}

fn spool(name: &str, price: f64, loaded: Option<Loaded>) -> Spool {
    Spool {
        name: name.to_owned(),
        material: "pla ".to_owned(),
        colour: [1, 2, 3],
        grams: 1000.0,
        left: 500.0,
        price,
        loaded,
        empty: false,
    }
}

fn add(store: &Store, spool: &Spool) -> RecordId {
    store.save(|c| save_spool(c, None, spool)).unwrap()
}

fn left(store: &Store, id: RecordId) -> f64 {
    let all = spools(store).unwrap();
    all.iter().find(|spool| spool.id == id).unwrap().body.left
}

fn near(found: f64, expected: f64) {
    assert!((found - expected).abs() < 1e-9, "{found} isn't {expected}");
}

#[test]
fn a_print_takes_its_filament_from_the_spool_it_used() {
    let (_folder, store) = library();
    let (slice, printer) = (sliced(&store), printer(&store));
    let Summary { grams, seconds, .. } = summary(&store, slice);
    let loaded = |slot: &str, spool: &str| {
        Some(Loaded {
            printer: printer.0,
            tray: tray(slot, spool),
        })
    };
    let black = add(&store, &spool("Black", 30.0, loaded("A", "one")));
    // Something else is there by now, so nobody knows which one this was.
    let old = add(&store, &spool("Old", 99.0, loaded("B", "zero")));
    let prices = Prices {
        filament: [("PLA".to_owned(), 20.0)].into(),
        electricity: 0.3,
        power: 100.0,
    };
    store.save(|c| prices.save(c)).unwrap();

    let first = end(
        &store,
        printer,
        slice,
        "A",
        seen(Doing::Finished, None, false),
    );
    near(left(&store, black), 500.0 - grams);
    let all = used(&store).unwrap();
    let [(owner, note)] = &all[..] else {
        panic!("{all:?}")
    };
    assert_eq!(
        (*owner, &note.body.name[..]),
        (Some(first), "Plate 1 of Lamp")
    );
    assert_eq!((note.body.spool, note.body.by_hand), (Some(black.0), false));
    near(note.body.at, 5000.0);
    // By the price of that spool, and not by the usual one.
    near(note.body.filament.unwrap(), grams * 0.03);
    near(note.body.electricity.unwrap(), seconds / 3600.0 * 0.1 * 0.3);

    // The spool isn't known, so the usual price counts and nothing is taken from another one.
    end(
        &store,
        printer,
        slice,
        "B",
        seen(Doing::Finished, Some(100.0), false),
    );
    near(left(&store, old), 500.0);
    // One that was stopped took less.
    end(
        &store,
        printer,
        slice,
        "A",
        seen(Doing::Cancelled, Some(25.0), false),
    );
    near(left(&store, black), 500.0 - 1.25 * grams);
    end(
        &store,
        printer,
        slice,
        "A",
        seen(Doing::Printing, Some(10.0), true),
    );
    near(left(&store, black), 500.0 - 2.25 * grams);
    let all: Vec<_> = used(&store)
        .unwrap()
        .into_iter()
        .map(|(_, u)| u.body)
        .collect();
    let part: Vec<_> = all.iter().map(|used| used.grams / grams).collect();
    for (found, expected) in part.iter().zip([1.0, 1.0, 0.25, 1.0]) {
        near(*found, expected);
    }
    assert_eq!(all[1].spool, None);
    near(all[1].filament.unwrap(), grams * 0.02);

    // Later prices change nothing about what was.
    store.save(|c| Prices::default().save(c)).unwrap();
    let before = used(&store).unwrap();
    end(
        &store,
        printer,
        slice,
        "B",
        seen(Doing::Failed, None, false),
    );
    let after = used(&store).unwrap();
    assert_eq!(after[..4], before[..]);
    assert_eq!(after[4].1.body.money(), None);

    let all: Vec<_> = after.iter().map(|(_, used)| &used.body).collect();
    let (whole, each) = add_up(all.iter().copied(), 0.0);
    assert_eq!((whole.prints, whole.unknown), (5, 1));
    near(whole.grams, 4.25 * grams);
    let money: f64 = all.iter().filter_map(|used| used.money()).sum();
    near(whole.money, money);
    assert_eq!(each.len(), 1);
    assert_eq!(each["PLA"], whole);
    assert_eq!(add_up(all.iter().copied(), 5000.1).0, Together::default());
}

/// The simulator shows how it works, but nobody has less filament after that.
#[test]
fn what_is_only_simulated_does_not_count() {
    let (_folder, store) = library();
    let (slice, printer) = (sliced(&store), printer_of(&store, Kind::Simulator));
    let grams = summary(&store, slice).grams;
    let loaded = Some(Loaded {
        printer: printer.0,
        tray: tray("A", "one"),
    });
    let black = add(&store, &spool("Black", 30.0, loaded));
    end(
        &store,
        printer,
        slice,
        "A",
        seen(Doing::Finished, None, false),
    );
    near(left(&store, black), 500.0);
    let note = used(&store).unwrap().remove(0).1;
    assert!(note.body.simulated && note.body.spool == Some(black.0));
    near(note.body.filament.unwrap(), grams * 0.03);
    assert_eq!(add_up([&note.body], 0.0).0, Together::default());
    store.save(|c| forget_used(c, note.id)).unwrap();
    near(left(&store, black), 500.0);
}

#[test]
fn a_spool_never_has_less_than_nothing() {
    let (_folder, store) = library();
    let (slice, printer) = (sliced(&store), printer(&store));
    let loaded = Some(Loaded {
        printer: printer.0,
        tray: tray("A", "one"),
    });
    let mut last = spool("Last", 0.0, loaded.clone());
    last.left = 0.01;
    let last = add(&store, &last);
    end(
        &store,
        printer,
        slice,
        "A",
        seen(Doing::Finished, None, false),
    );
    near(left(&store, last), 0.0);
    // There's room for one spool in each place.
    let new = add(&store, &spool("New", 25.0, loaded));
    let all = spools(&store).unwrap();
    let there: Vec<_> = all
        .iter()
        .map(|s| (s.id, s.body.loaded.is_some()))
        .collect();
    assert_eq!(there, [(last, false), (new, true)]);
    // An empty one isn't anywhere.
    let mut empty = all[1].body.clone();
    empty.empty = true;
    store
        .save(|c| save_spool(c, Some(&all[1]), &empty))
        .unwrap();
    end(
        &store,
        printer,
        slice,
        "A",
        seen(Doing::Finished, None, false),
    );
    near(left(&store, new), 500.0);
    assert_eq!(used(&store).unwrap()[1].1.body.spool, None);
}

#[test]
fn a_print_from_elsewhere_counts_once_somebody_says_what_it_was() {
    let (_folder, store) = library();
    let (slice, printer) = (sliced(&store), printer(&store));
    let grams = summary(&store, slice).grams;
    let black = add(&store, &spool("Black", 30.0, None));
    let elsewhere = store.save(|c| c.add_record("print-from-elsewhere", Some(printer), &1));
    let elsewhere = elsewhere.unwrap();
    let say = |print: Option<RecordId>| {
        store.save(|c| printed_elsewhere(c, print, slice, Some(black), 7000.0))
    };
    say(Some(elsewhere)).unwrap();
    assert!(say(Some(elsewhere)).is_err());
    say(None).unwrap();
    near(left(&store, black), 500.0 - 2.0 * grams);
    let all = used(&store).unwrap();
    let by_hand: Vec<_> = all
        .iter()
        .map(|(owner, u)| (*owner, u.body.by_hand))
        .collect();
    assert_eq!(by_hand, [(Some(elsewhere), false), (None, true)]);

    // It was a mistake.
    for (_, note) in &all {
        store.save(|c| forget_used(c, note.id)).unwrap();
    }
    near(left(&store, black), 500.0);
    assert!(used(&store).unwrap().is_empty());
    say(Some(elsewhere)).unwrap();
    // Without its spool, there's nothing to give back.
    store.save(|c| delete_spool(c, black)).unwrap();
    let note = used(&store).unwrap().remove(0).1;
    store.save(|c| forget_used(c, note.id)).unwrap();
    assert!(used(&store).unwrap().is_empty());
}

/// The form can be open for hours.
#[test]
fn what_a_print_takes_while_a_spool_is_changed_still_counts() {
    let (_folder, store) = library();
    let slice = sliced(&store);
    let grams = summary(&store, slice).grams;
    let black = add(&store, &spool("Black", 30.0, None));
    let before = spools(&store).unwrap().remove(0);
    let print = |c: &Changes<'_>| printed_elsewhere(c, None, slice, Some(black), 7000.0);
    store.save(print).unwrap();

    let mut new = before.body.clone();
    new.name = "Blue".to_owned();
    store.save(|c| save_spool(c, Some(&before), &new)).unwrap();
    near(left(&store, black), 500.0 - grams);
    assert_eq!(spools(&store).unwrap()[0].body.name, "Blue");
    // Somebody weighed it.
    new.left = 450.0;
    store.save(|c| save_spool(c, Some(&before), &new)).unwrap();
    near(left(&store, black), 450.0);
}

#[test]
fn a_spool_has_to_make_sense() {
    let (_folder, store) = library();
    let good = spool(" Black ", 30.0, None);
    add(&store, &good);
    let before = spools(&store).unwrap().remove(0);
    let saved = &before.body;
    assert_eq!((&saved.name[..], &saved.material[..]), ("Black", "PLA"));
    let bad: [&dyn Fn(&mut Spool); 7] = [
        &|s| s.name = "  ".to_owned(),
        &|s| s.name = "x".repeat(101),
        &|s| s.material = String::new(),
        &|s| s.grams = 0.0,
        &|s| s.left = -1.0,
        &|s| s.left = f64::NAN,
        &|s| s.price = 1e9,
    ];
    for (number, change) in bad.iter().enumerate() {
        let mut spool = good.clone();
        change(&mut spool);
        let saved = store.save(|c| save_spool(c, Some(&before), &spool));
        assert!(saved.is_err(), "{number}");
    }
    assert_eq!(&spools(&store).unwrap()[0].body, saved);
}

#[test]
fn costs_are_only_told_for_prices_that_are_known() {
    let mut prices = Prices::default();
    let of = |prices: &Prices, material: &str| prices.of(material, None, 100.0, 7200.0);
    assert_eq!(of(&prices, "PLA"), [None, None]);
    prices.filament.insert("PLA".to_owned(), 25.0);
    prices.electricity = 0.3;
    assert_eq!(of(&prices, "PLA"), [Some(2.5), None]);
    prices.power = 100.0;
    // Two hours at 100 W are 0.2 kWh.
    assert_eq!(of(&prices, "PLA"), [Some(2.5), Some(0.06)]);
    assert_eq!(of(&prices, "PETG"), [None, Some(0.06)]);
    assert_eq!(
        prices.of("PETG", Some(40.0), 100.0, 0.0),
        [Some(4.0), Some(0.0)]
    );
}
