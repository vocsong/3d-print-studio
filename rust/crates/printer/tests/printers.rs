//! Printers from the outside, with a simulated one and a clock that only moves when it's told to.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use studio_core::{Error, JobId, MemorySecrets, RecordId, Store};
use studio_printer::{
    Basis, Clock, Ended, Obstacle, Printers, View,
    link::{
        Abilities, Action, Answer, Change, Contact, Declined, Doing, Link, Mark, Picture, Place,
        Receipt, Start, Trouble,
    },
    records::{CareStep, CheckedSpool, OrderSent, Outcome, PrintRecord, Stage, Verdict},
    simulator::Simulator,
};
use studio_slicer::{SLICE, SliceRequest, made_up_slice, queue_slice, save_slice};

/// What the link does when it's asked to start something.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Fault {
    #[default]
    None,
    /// It stops working before anything is sent.
    BreaksBefore,
    /// It stops working after the order went out.
    BreaksAfter,
}

/// A simulated printer behind a link that can break, and that lets something happen in between.
struct Rigged {
    simulator: Simulator,
    fault: Arc<Mutex<Fault>>,
    after_file: AfterFile,
    /// Called right before an order goes out.
    before_order: BeforeOrder,
}

type AfterFile = Arc<Mutex<Option<Box<dyn FnOnce(&Simulator) + Send>>>>;
type BeforeOrder = Arc<Mutex<Option<Box<dyn FnMut() + Send>>>>;

impl Link for Rigged {
    fn listen(&mut self) {}

    fn contact(&mut self) -> Contact {
        self.simulator.contact()
    }

    fn abilities(&self, contact: &Contact) -> Abilities {
        self.simulator.abilities(contact)
    }

    fn send_file(&mut self, file: &[u8], name: &str) -> Result<Receipt, Declined> {
        let receipt = self.simulator.send_file(file, name);
        if let Some(then) = self.after_file.lock().unwrap().take() {
            then(&self.simulator);
        }
        receipt
    }

    fn start(&mut self, start: &Start) -> Result<Answer, Declined> {
        if let Some(before) = &mut *self.before_order.lock().unwrap() {
            before();
        }
        let fault = *self.fault.lock().unwrap();
        assert_ne!(fault, Fault::BreaksBefore, "a test");
        let answer = self.simulator.start(start);
        assert_ne!(fault, Fault::BreaksAfter, "a test");
        answer
    }

    fn change(&mut self, change: &Change) -> Result<Answer, Declined> {
        if let Some(before) = &mut *self.before_order.lock().unwrap() {
            before();
        }
        self.simulator.change(change)
    }

    fn picture(&mut self) -> Option<Picture> {
        self.simulator.picture()
    }
}

type Over = (RecordId, Doing, Option<f64>, bool);

struct Shop {
    store: Option<Arc<Store>>,
    printers: Option<Printers>,
    time: Arc<AtomicU64>,
    /// Printers keep existing while Studio is closed.
    simulators: Arc<Mutex<BTreeMap<RecordId, Simulator>>>,
    fault: Arc<Mutex<Fault>>,
    after_file: AfterFile,
    before_order: BeforeOrder,
    /// The prints that were said to be over: what each did last, how far it was, and whether that's
    /// only known because the printer went on to something else.
    over: Arc<Mutex<Vec<Over>>>,
    /// Whoever hears about them can't save it.
    broken: Arc<AtomicBool>,
    printer: RecordId,
    slice: JobId,
    /// Last, because it can only be deleted once nothing in it is open.
    folder: tempfile::TempDir,
}

impl Shop {
    /// A printer called "Workshop", and a sliced plate.
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut shop = Self {
            folder,
            store: None,
            printers: None,
            time: Arc::new(AtomicU64::new(1_000_000)),
            simulators: Arc::default(),
            fault: Arc::default(),
            after_file: Arc::default(),
            before_order: Arc::default(),
            over: Arc::default(),
            broken: Arc::default(),
            printer: RecordId(0),
            slice: JobId(0),
        };
        shop.open();
        shop.slice = shop.sliced("Plate 1 of Lamp");
        shop.printer = shop.printers().add_simulator("Workshop").unwrap();
        shop.tick();
        shop
    }

    fn sliced(&self, name: &str) -> JobId {
        let store = self.store.as_ref().unwrap();
        let request = SliceRequest {
            project: 1,
            revision: 1,
            plate: "1".to_owned(),
            profile: "made-up-pla".to_owned(),
            hash: String::new(),
            accepted: false,
            name: name.to_owned(),
        };
        let id = queue_slice(store, &request).unwrap();
        store
            .run_next_job(SLICE, |_| made_up_slice(store), save_slice)
            .unwrap();
        id
    }

    fn open(&mut self) {
        let store = Arc::new(Store::open(self.folder.path()).unwrap());
        let time = self.time.clone();
        let clock: Clock = Arc::new(move || time.load(Ordering::Relaxed) as f64 / 10.0);
        let (known, fault) = (self.simulators.clone(), self.fault.clone());
        let (after_file, simulated) = (self.after_file.clone(), clock.clone());
        let before_order = self.before_order.clone();
        let connect = Box::new(move |id, record: &studio_printer::records::PrinterRecord| {
            let mut known = known.lock().unwrap();
            let new = || Simulator::new(&record.serial, None, simulated.clone());
            Box::new(Rigged {
                simulator: known.entry(id).or_insert_with(new).clone(),
                fault: fault.clone(),
                after_file: after_file.clone(),
                before_order: before_order.clone(),
            }) as Box<dyn Link>
        });
        let keys = Arc::new(MemorySecrets::default());
        let (over, broken) = (self.over.clone(), self.broken.clone());
        let ended: Ended = Arc::new(move |changes, printer, print| {
            changes.add_record("over", Some(print.id), &printer.0)?;
            if broken.load(Ordering::Relaxed) {
                return Err(Error::NotFound("anything"));
            }
            let seen = print.body.seen.unwrap();
            let mut over = over.lock().unwrap();
            over.push((print.id, seen.doing, seen.percent, seen.lost));
            Ok(())
        });
        let news = Arc::new(|| {});
        let printers =
            Printers::open_without_threads(store.clone(), keys, connect, clock, news, ended);
        (self.store, self.printers) = (Some(store), Some(printers.unwrap()));
    }

    /// Closes Studio and opens it again.
    fn restart(&mut self) {
        self.printers = None;
        self.store = None;
        self.open();
    }

    fn printers(&self) -> &Printers {
        self.printers.as_ref().unwrap()
    }

    fn simulator(&self) -> Simulator {
        self.simulators.lock().unwrap()[&self.printer].clone()
    }

    fn tick(&self) {
        self.printers().tick(self.printer);
    }

    fn wait(&self, seconds: u64) {
        self.time.fetch_add(seconds * 10, Ordering::Relaxed);
    }

    fn view(&self) -> View {
        let views = self.printers().list();
        let mut views = views.into_iter();
        views.find(|view| view.id == self.printer).unwrap()
    }

    fn basis(&self) -> Basis {
        self.view().basis
    }

    fn print(&self, id: RecordId) -> PrintRecord {
        let view = self.view();
        let mut all = view.waiting.iter().chain(&view.prints);
        all.find(|print| print.id == id).unwrap().body.clone()
    }

    fn queue(&self) -> RecordId {
        let trays = vec![slot("A")];
        self.printers()
            .queue(self.printer, self.slice, trays, None)
            .unwrap()
    }

    fn start(&self, print: RecordId) -> Result<(), Vec<Obstacle>> {
        self.printers()
            .start_print(self.printer, print, &self.basis())
    }

    /// A print that's going on.
    fn printing(&self) -> (RecordId, String) {
        let print = self.queue();
        self.start(print).unwrap();
        self.tick();
        self.tick();
        let record = self.print(print);
        assert_eq!(record.stage, Stage::Seen);
        (print, record.job.unwrap())
    }

    fn order(&self, action: Action, job: &str, doing: Doing) -> Result<(), Obstacle> {
        self.printers().order(self.printer, action, job, doing)
    }

    fn starts(&self) -> usize {
        self.simulator().state().starts.len()
    }
}

fn slot(name: &str) -> Place {
    Place {
        unit: "1".to_owned(),
        slot: name.to_owned(),
    }
}

#[test]
fn a_print_goes_from_the_queue_to_the_end() {
    let shop = Shop::new();
    let needs = shop.printers().needs(shop.slice).unwrap();
    assert_eq!(
        (&needs.name[..], &needs.materials[..]),
        ("Plate 1 of Lamp", &["PLA".to_owned()][..])
    );
    let print = shop.queue();
    // It never starts by itself.
    for _ in 0..5 {
        shop.wait(5);
        shop.tick();
    }
    assert_eq!(
        (shop.starts(), shop.print(print).stage),
        (0, Stage::Waiting)
    );
    assert_eq!(shop.printers().in_the_way(shop.printer, print), []);
    shop.start(print).unwrap();
    assert_eq!(shop.print(print).stage, Stage::Sending);
    shop.tick();
    let record = shop.print(print);
    // The printer got the order. What it does is only known once it's seen.
    assert_eq!((record.stage, record.seen), (Stage::Accepted, None));
    let start = shop.simulator().state().starts[0].clone();
    assert_eq!(
        (&start.trays[..], start.mark.print),
        (&[slot("A")][..], print.0)
    );
    assert_eq!(
        (&start.file.sha256, start.file.size),
        (&record.sha256, record.size)
    );
    assert_eq!(record.receipt, Some(start.file));
    shop.wait(1);
    shop.tick();
    let record = shop.print(print);
    assert_eq!(record.seen.unwrap().doing, Doing::Printing);
    let early = shop.printers().rate(shop.printer, print, Verdict::Good);
    assert_eq!(early, Err(Obstacle::StillBusy));

    shop.simulator().state().end(Doing::Finished);
    shop.tick();
    let record = shop.print(print);
    assert_eq!(
        (record.stage, record.seen.unwrap().doing),
        (Stage::Seen, Doing::Finished)
    );
    shop.printers()
        .rate(shop.printer, print, Verdict::CouldBeBetter)
        .unwrap();
    assert_eq!(shop.print(print).result, Some(Verdict::CouldBeBetter));
    assert_eq!(shop.starts(), 1);
    // The same again is a new print, with spools chosen for now.
    let again = shop
        .printers()
        .queue(shop.printer, shop.slice, vec![slot("B")], Some(print));
    let again = shop.print(again.unwrap());
    assert_eq!((again.again, again.stage), (Some(print.0), Stage::Waiting));
}

/// Others keep account of what prints took, and nothing may count twice or get lost.
#[test]
fn a_print_that_is_over_is_told_once() {
    let mut shop = Shop::new();
    let over = shop.over.clone();
    let told = || std::mem::take(&mut *over.lock().unwrap());
    let notes = |shop: &Shop| {
        let store = shop.store.as_ref().unwrap();
        store.every_record::<i64>("over").unwrap().len()
    };
    let (print, _) = shop.printing();
    assert_eq!(told(), []);
    shop.simulator().state().end(Doing::Finished);
    shop.simulator().state().look.percent = Some(100.0);
    for _ in 0..3 {
        shop.tick();
    }
    assert_eq!(told(), [(print, Doing::Finished, Some(100.0), false)]);
    // Also not after a restart, when the printer still says so.
    shop.restart();
    shop.tick();
    assert_eq!(told(), []);

    // One that ended while Studio was closed.
    let (print, _) = shop.printing();
    shop.simulator().state().end(Doing::Cancelled);
    shop.simulator().state().look.percent = Some(40.0);
    shop.restart();
    shop.tick();
    assert_eq!(told(), [(print, Doing::Cancelled, Some(40.0), false)]);
    assert_eq!(notes(&shop), 2);

    // If that can't be saved, what the printer says still is, and nothing half stays.
    shop.broken.store(true, Ordering::Relaxed);
    let (print, _) = shop.printing();
    shop.simulator().state().end(Doing::Failed);
    shop.tick();
    assert_eq!(shop.print(print).seen.unwrap().doing, Doing::Failed);
    assert_eq!((told().len(), notes(&shop)), (0, 2));
}

#[test]
fn starting_twice_starts_once() {
    let shop = Shop::new();
    let (first, second) = (shop.queue(), shop.queue());
    let basis = shop.basis();
    let start = |print| shop.printers().start_print(shop.printer, print, &basis);
    start(first).unwrap();
    assert_eq!(start(first), Err(vec![Obstacle::NotWaiting]));
    assert_eq!(start(second), Err(vec![Obstacle::OtherPrint]));
    for _ in 0..4 {
        shop.tick();
    }
    assert_eq!(shop.starts(), 1);
    assert_eq!(shop.start(second), Err(vec![Obstacle::Busy]));
}

#[test]
fn the_right_spool_has_to_be_there_until_the_end() {
    let shop = Shop::new();
    let queue = |trays: Vec<Place>| shop.printers().queue(shop.printer, shop.slice, trays, None);
    let spool = |place: &str, has: Option<&str>| Obstacle::Spool {
        place: slot(place),
        needs: "PLA".to_owned(),
        has: has.map(str::to_owned),
    };
    assert_eq!(queue(vec![slot("C")]), Err(vec![spool("C", Some("PETG"))]));
    assert_eq!(queue(vec![slot("D")]), Err(vec![spool("D", None)]));
    let none = Obstacle::NoSpool {
        material: "PLA".to_owned(),
    };
    assert_eq!(queue(Vec::new()), Err(vec![none]));

    // Another spool of the same kind still means that somebody has to look.
    let print = shop.queue();
    shop.simulator().state().look.trays[0].spool = Some("another".to_owned());
    shop.tick();
    assert_eq!(shop.start(print), Err(vec![Obstacle::SpoolsChanged]));
    let choose = |tray: &str| {
        shop.printers()
            .choose_spools(shop.printer, print, vec![slot(tray)])
    };
    assert_eq!(choose("C"), Err(vec![spool("C", Some("PETG"))]));
    choose("B").unwrap();

    // It changes while the file is on its way. Nothing starts then.
    *shop.after_file.lock().unwrap() = Some(Box::new(|simulator| {
        simulator.state().look.trays[1].spool = Some("swapped".to_owned());
    }));
    shop.start(print).unwrap();
    shop.tick();
    let record = shop.print(print);
    assert_eq!((record.stage, record.ordered), (Stage::NotSent, None));
    assert_eq!(record.note, Some(Obstacle::SpoolsChanged.to_string()));
    assert_eq!(shop.starts(), 0);
}

#[test]
fn old_news_and_anything_new_mean_looking_again() {
    let shop = Shop::new();
    let print = shop.queue();
    let basis = shop.basis();
    let start = |basis: &Basis| shop.printers().start_print(shop.printer, print, basis);
    // No news for a while.
    shop.simulator().state().silent = true;
    shop.wait(13);
    shop.tick();
    assert_eq!(start(&basis), Err(vec![Obstacle::Old]));
    // It's back, but nobody saw what happened in between.
    shop.simulator().state().silent = false;
    shop.tick();
    assert_eq!(start(&basis), Err(vec![Obstacle::Changed]));

    // How warm it is doesn't matter.
    let basis = shop.basis();
    shop.simulator().state().look.bed_heat = Some(40.0);
    shop.wait(3);
    shop.tick();
    assert_eq!(shop.basis(), basis);
    // Everything that's wrong is said at once.
    {
        let simulator = shop.simulator();
        let mut state = simulator.state();
        state.look.nozzle = Some(0.6);
        state.look.plate = None;
        state.look.free = Some(10);
    }
    shop.tick();
    let nozzle = Obstacle::Nozzle {
        needs: 0.4,
        has: Some(0.6),
    };
    let plate = Obstacle::Plate {
        needs: "Textured PEI Plate".to_owned(),
        has: None,
    };
    let all = vec![nozzle, plate, Obstacle::Full];
    assert_eq!(shop.printers().in_the_way(shop.printer, print), all);
    assert_eq!(start(&shop.basis()), Err(all));
    shop.simulator().state().trouble = Some(Trouble::Unreachable);
    shop.tick();
    let lost = Obstacle::Lost(Trouble::Unreachable);
    assert_eq!(shop.printers().in_the_way(shop.printer, print), [lost]);
}

#[test]
fn a_start_that_waits_too_long_is_not_sent() {
    let shop = Shop::new();
    let print = shop.queue();
    shop.start(print).unwrap();
    shop.wait(601);
    shop.tick();
    let record = shop.print(print);
    assert_eq!((record.stage, shop.starts()), (Stage::NotSent, 0));
    assert_eq!(record.note, Some(Obstacle::TooLate.to_string()));
}

/// The heart of it: whatever breaks around the order to start, that order goes out once at most.
#[test]
fn an_order_that_may_have_arrived_is_never_sent_again() {
    for fault in [Fault::BreaksBefore, Fault::BreaksAfter] {
        let mut shop = Shop::new();
        let print = shop.queue();
        shop.start(print).unwrap();
        *shop.fault.lock().unwrap() = fault;
        shop.tick();
        *shop.fault.lock().unwrap() = Fault::None;
        let went_out = usize::from(fault == Fault::BreaksAfter);
        assert_eq!(shop.starts(), went_out);
        let record = shop.print(print);
        assert_eq!(record.stage, Stage::Unclear, "{fault:?}");
        assert!(record.ordered.is_some());
        // Nothing else starts until it's clear, not even after closing Studio.
        let next = shop.queue();
        for restart in [false, true] {
            if restart {
                shop.restart();
            }
            // Studio only has old news about the printer now.
            shop.simulator().state().silent = true;
            for _ in 0..3 {
                shop.wait(1);
                shop.tick();
            }
            shop.simulator().state().silent = false;
            assert_eq!(shop.starts(), went_out);
            assert_eq!(shop.print(print).stage, Stage::Unclear);
            let wrong = shop.start(next).unwrap_err();
            assert!(wrong.contains(&Obstacle::Unclear), "{wrong:?}");
        }
        shop.wait(1);
        shop.tick();
        if fault == Fault::BreaksAfter {
            // The printer shows it, so it did start.
            assert_eq!(shop.print(print).seen.unwrap().doing, Doing::Printing);
            let not = shop.printers().did_not_start(shop.printer, print, true);
            assert_eq!(not, Err(Obstacle::NothingToSettle));
        } else {
            // It's idle. Only a person can say that it never started.
            assert_eq!(shop.print(print).stage, Stage::Unclear);
            shop.printers()
                .did_not_start(shop.printer, print, true)
                .unwrap();
            assert_eq!(shop.print(print).stage, Stage::NotStarted);
            let waiting = shop.view().waiting;
            assert_eq!((waiting.len(), waiting[1].body.again), (2, Some(print.0)));
            assert_eq!(waiting[1].body.ordered, None);
            shop.start(next).unwrap();
        }
        assert_eq!(shop.starts(), went_out);
    }
}

/// The computer loses power at the very moment an order goes out. The library is what was on the drive
/// then.
#[test]
fn a_crash_while_an_order_goes_out_does_not_send_it_twice() {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let there = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &there);
            } else if entry.file_name() != "studio.lock" {
                std::fs::copy(entry.path(), there).unwrap();
            }
        }
    }
    let mut shop = Shop::new();
    let crashed = |shop: &Shop| {
        let (from, to) = (shop.folder.path().to_owned(), tempfile::tempdir().unwrap());
        let there = to.path().to_owned();
        let copied = Arc::new(AtomicU64::new(0));
        let count = copied.clone();
        *shop.before_order.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(
                count.fetch_add(1, Ordering::Relaxed),
                0,
                "it went out twice"
            );
            copy(&from, &there);
        }));
        (to, copied)
    };
    // Starting a print.
    let print = shop.queue();
    let (folder, copied) = crashed(&shop);
    shop.start(print).unwrap();
    shop.tick();
    assert_eq!((copied.load(Ordering::Relaxed), shop.starts()), (1, 1));
    (shop.printers, shop.store) = (None, None);
    shop.folder = folder;
    shop.open();
    let record = shop.print(print);
    assert_eq!(record.stage, Stage::Unclear);
    assert!(record.ordered.is_some());
    shop.wait(1);
    shop.tick();
    // The printer did get it, and shows so.
    assert_eq!(shop.print(print).stage, Stage::Seen);
    assert_eq!(shop.starts(), 1);

    // The same for stopping it.
    let job = shop.print(print).job.unwrap();
    let (folder, copied) = crashed(&shop);
    shop.order(Action::Stop, &job, Doing::Printing).unwrap();
    shop.tick();
    let changes = |shop: &Shop| shop.simulator().state().changes.len();
    assert_eq!((copied.load(Ordering::Relaxed), changes(&shop)), (1, 1));
    // Somebody starts another one in the meantime.
    shop.simulator().state().start_elsewhere("next");
    (shop.printers, shop.store) = (None, None);
    shop.folder = folder;
    shop.open();
    assert_eq!(shop.view().order.unwrap().body.sent, OrderSent::Maybe);
    for _ in 0..3 {
        shop.wait(1);
        shop.tick();
    }
    assert_eq!(changes(&shop), 1);
    assert_eq!(shop.simulator().state().look.doing, Some(Doing::Printing));
}

#[test]
fn what_was_not_sent_yet_is_given_up_when_studio_closes() {
    let mut shop = Shop::new();
    let print = shop.queue();
    shop.start(print).unwrap();
    shop.restart();
    for _ in 0..3 {
        shop.wait(1);
        shop.tick();
    }
    let record = shop.print(print);
    assert_eq!(
        (record.stage, record.ordered, shop.starts()),
        (Stage::NotSent, None, 0)
    );
}

#[test]
fn a_lost_answer_is_settled_by_what_the_printer_shows() {
    let shop = Shop::new();
    shop.simulator().state().loses_answers = true;
    let print = shop.queue();
    shop.start(print).unwrap();
    shop.tick();
    let record = shop.print(print);
    assert_eq!(record.stage, Stage::Unclear);
    assert!(record.note.is_some());
    shop.wait(1);
    shop.tick();
    let record = shop.print(print);
    assert_eq!((record.stage, record.note), (Stage::Seen, None));

    // The printer said yes, but never shows the print.
    let shop = Shop::new();
    let print = shop.queue();
    shop.start(print).unwrap();
    shop.tick();
    {
        let simulator = shop.simulator();
        let mut state = simulator.state();
        (state.look.doing, state.look.job) = (Some(Doing::Idle), None);
    }
    shop.wait(500);
    shop.tick();
    assert_eq!(shop.print(print).stage, Stage::Accepted);
    shop.wait(101);
    shop.tick();
    assert_eq!(shop.print(print).stage, Stage::Unclear);
}

#[test]
fn a_print_from_elsewhere_is_never_taken_for_ours() {
    let shop = Shop::new();
    shop.simulator().state().loses_answers = true;
    let print = shop.queue();
    shop.start(print).unwrap();
    shop.tick();
    let record = shop.print(print);
    // The same file, even under the same name, but without the mark of this print.
    for mark in [
        None,
        Some(Mark {
            print: print.0 + 1,
            file: record.sha256.clone(),
        }),
        Some(Mark {
            print: print.0,
            file: "0".repeat(64),
        }),
    ] {
        shop.simulator().state().look.job.as_mut().unwrap().mark = mark;
        shop.wait(1);
        shop.tick();
        assert_eq!(shop.print(print).stage, Stage::Unclear);
    }
    let elsewhere = shop.view().elsewhere;
    assert_eq!(elsewhere.len(), 1);
    assert_eq!(elsewhere[0].body.seen.doing, Doing::Printing);

    // A number that's only a hint doesn't count for anything.
    {
        let simulator = shop.simulator();
        let mut state = simulator.state();
        state.start_elsewhere("hint");
        state.look.job.as_mut().unwrap().sure = false;
    }
    shop.tick();
    assert_eq!(shop.view().elsewhere.len(), 1);
    assert_eq!(
        shop.order(Action::Stop, "hint", Doing::Printing),
        Err(Obstacle::Unclear)
    );
}

#[test]
fn studio_says_when_it_did_not_see_the_end() {
    let shop = Shop::new();
    let (print, _) = shop.printing();
    shop.simulator().state().start_elsewhere("other");
    shop.wait(1);
    shop.tick();
    let seen = shop.print(print).seen.unwrap();
    assert!(seen.lost && seen.doing == Doing::Printing);
    let over = shop.over.lock().unwrap().clone();
    assert!(
        matches!(over[..], [(_, Doing::Printing, _, true)]),
        "{over:?}"
    );
    shop.printers()
        .rate(shop.printer, print, Verdict::Good)
        .unwrap();
    {
        let simulator = shop.simulator();
        let mut state = simulator.state();
        (state.look.doing, state.look.job) = (Some(Doing::Idle), None);
    }
    shop.wait(1);
    shop.tick();
    assert!(shop.view().elsewhere[0].body.seen.lost);
}

#[test]
fn orders_only_go_to_the_job_that_was_on_the_screen() {
    let shop = Shop::new();
    let (_, job) = shop.printing();
    assert_eq!(
        shop.order(Action::Resume, &job, Doing::Printing),
        Err(Obstacle::NotNow)
    );
    assert_eq!(
        shop.order(Action::Pause, "other", Doing::Printing),
        Err(Obstacle::OtherJob)
    );
    assert_eq!(
        shop.order(Action::Pause, &job, Doing::Paused),
        Err(Obstacle::OtherJob)
    );
    shop.order(Action::Pause, &job, Doing::Printing).unwrap();
    assert_eq!(
        shop.order(Action::Stop, &job, Doing::Printing),
        Err(Obstacle::OtherOrder)
    );
    shop.tick();
    // It got the order. Whether it does it shows later.
    let order = shop.view().order.unwrap();
    assert_eq!(
        (order.body.sent, order.body.outcome),
        (OrderSent::Received, None)
    );
    shop.wait(1);
    shop.tick();
    assert!(shop.view().order.is_none());
    shop.order(Action::Stop, &job, Doing::Paused).unwrap();
    shop.tick();
    shop.wait(1);
    shop.tick();
    let view = shop.view();
    assert_eq!(view.prints[0].body.seen.unwrap().doing, Doing::Cancelled);
    assert!(view.order.is_none());
    assert_eq!(shop.simulator().state().changes.len(), 2);
}

#[test]
fn an_order_is_dropped_if_anything_changed_before_it_went_out() {
    let shop = Shop::new();
    let (_, job) = shop.printing();
    shop.order(Action::Stop, &job, Doing::Printing).unwrap();
    // Somebody paused it on the printer.
    shop.simulator().state().look.doing = Some(Doing::Paused);
    shop.tick();
    assert!(shop.view().order.is_none());
    assert_eq!(shop.simulator().state().changes, []);
    // The same for an order that waited too long.
    shop.order(Action::Stop, &job, Doing::Paused).unwrap();
    shop.wait(16);
    shop.tick();
    assert_eq!(shop.simulator().state().changes, []);
}

#[test]
fn an_order_without_an_answer_is_not_repeated_for_the_next_print() {
    let mut shop = Shop::new();
    let (_, job) = shop.printing();
    shop.simulator().state().loses_answers = true;
    shop.simulator().state().silent = true;
    shop.order(Action::Stop, &job, Doing::Printing).unwrap();
    shop.tick();
    let order = shop.view().order.unwrap();
    assert_eq!(order.body.sent, OrderSent::Maybe);
    assert!(order.body.note.is_some());
    // Another print is there after a restart. The old order has nothing to do with it.
    shop.simulator().state().silent = false;
    shop.simulator().state().start_elsewhere("next");
    shop.restart();
    assert!(shop.view().order.is_some());
    for _ in 0..3 {
        shop.wait(1);
        shop.tick();
    }
    assert!(shop.view().order.is_none());
    assert_eq!(shop.simulator().state().changes.len(), 1);
    assert_eq!(shop.simulator().state().look.doing, Some(Doing::Printing));
}

#[test]
fn a_person_can_settle_an_order() {
    let shop = Shop::new();
    let (_, job) = shop.printing();
    shop.simulator().state().loses_answers = true;
    shop.order(Action::Pause, &job, Doing::Printing).unwrap();
    shop.tick();
    // The printer went on as if nothing had happened.
    shop.simulator().state().look.doing = Some(Doing::Printing);
    shop.wait(1);
    shop.tick();
    let order = shop.view().order.unwrap();
    assert_eq!(
        shop.order(Action::Stop, &job, Doing::Printing),
        Err(Obstacle::OtherOrder)
    );
    shop.printers()
        .looked_at_order(shop.printer, order.id)
        .unwrap();
    let again = shop.printers().looked_at_order(shop.printer, order.id);
    assert_eq!(again, Err(Obstacle::NothingToSettle));
    shop.order(Action::Stop, &job, Doing::Printing).unwrap();
}

#[test]
fn what_a_person_checked_counts_until_the_printer_says_otherwise() {
    let shop = Shop::new();
    let check = |nozzle: Option<f64>, plate: Option<&str>, spools: Vec<CheckedSpool>| {
        let plate = plate.map(str::to_owned);
        shop.printers()
            .check_in_person(shop.printer, nozzle, plate, spools, &shop.basis())
    };
    let spool = |place: &str, material: &str| CheckedSpool {
        place: slot(place),
        material: material.to_owned(),
        grams: Some(420.0),
    };
    // It can't overrule the printer, and only fills in what the printer doesn't know.
    assert_eq!(
        check(Some(0.6), None, Vec::new()),
        Err(Obstacle::Contradiction)
    );
    assert_eq!(
        check(None, Some("Cool Plate"), Vec::new()),
        Err(Obstacle::Contradiction)
    );
    assert_eq!(
        check(None, None, vec![spool("A", "PETG")]),
        Err(Obstacle::NotASpool)
    );
    assert_eq!(
        check(None, None, vec![spool("E", "PLA")]),
        Err(Obstacle::NotASpool)
    );
    let twice = vec![spool("D", "PLA"), spool("D", "PLA")];
    assert_eq!(check(None, None, twice), Err(Obstacle::NotASpool));

    let old = shop.queue();
    {
        let simulator = shop.simulator();
        let mut state = simulator.state();
        (state.look.nozzle, state.look.plate) = (None, None);
    }
    shop.tick();
    check(
        Some(0.4),
        Some("Textured PEI Plate"),
        vec![spool("D", " pla ")],
    )
    .unwrap();
    let view = shop.view();
    assert_eq!(
        (view.nozzle, view.plate.as_deref()),
        (Some(0.4), Some("Textured PEI Plate"))
    );
    assert_eq!(view.material(&slot("D")), Some("PLA"));
    assert_eq!(view.facts.spools[0].grams, Some(420.0));
    // Spools that were chosen before have to be looked at again.
    assert_eq!(shop.start(old), Err(vec![Obstacle::SpoolsChanged]));
    let trays = vec![slot("D")];
    shop.printers()
        .queue(shop.printer, shop.slice, trays, None)
        .unwrap();

    // The printer finds out by itself that it's another one.
    shop.simulator().state().look.nozzle = Some(0.6);
    shop.simulator().state().look.trays[3].spool = Some("new".to_owned());
    shop.tick();
    let view = shop.view();
    assert_eq!((view.nozzle, view.material(&slot("D"))), (Some(0.6), None));
    assert_eq!(view.plate.as_deref(), Some("Textured PEI Plate"));
    // New firmware, so nothing that was checked before counts.
    shop.simulator().state().look.firmware = Some("2.0.0".to_owned());
    shop.tick();
    assert_eq!(shop.view().plate, None);
    // What was on the screen isn't what's there any more.
    let basis = shop.basis();
    shop.simulator().state().look.nozzle = None;
    shop.tick();
    let late = shop
        .printers()
        .check_in_person(shop.printer, None, None, Vec::new(), &basis);
    assert_eq!(late, Err(Obstacle::Changed));
}

#[test]
fn unknown_firmware_means_only_watching() {
    let shop = Shop::new();
    let print = shop.queue();
    shop.simulator().state().look.firmware = Some("9.9.9".to_owned());
    shop.tick();
    assert_eq!(shop.start(print), Err(vec![Obstacle::CannotPrint]));
    let queue = shop
        .printers()
        .queue(shop.printer, shop.slice, vec![slot("A")], None);
    assert_eq!(queue, Err(vec![Obstacle::CannotPrint]));
    shop.simulator().state().start_elsewhere("job");
    shop.tick();
    let stop = shop.order(Action::Stop, "job", Doing::Printing);
    assert_eq!(stop, Err(Obstacle::CannotDoThat));
    // Another printer answers at the same place.
    shop.simulator().state().look.serial = "SOMEONE".to_owned();
    shop.tick();
    assert_eq!(shop.view().contact, Contact::Refused(Trouble::Identity));
}

#[test]
fn care_keeps_everything_waiting_until_the_printer_is_back() {
    let mut shop = Shop::new();
    let print = shop.queue();
    let basis = shop.basis();
    let next = |shop: &Shop, step: CareStep| shop.printers().go_on_with_care(shop.printer, step);
    assert_eq!(next(&shop, CareStep::GoOnline), Err(Obstacle::NotNow));
    shop.printers().begin_care(shop.printer).unwrap();
    assert_eq!(
        shop.printers().begin_care(shop.printer),
        Err(Obstacle::Care)
    );
    assert_eq!(shop.start(print), Err(vec![Obstacle::Care]));
    next(&shop, CareStep::GoOnline).unwrap();
    assert_eq!(next(&shop, CareStep::GoOnline), Err(Obstacle::NotNow));
    // It takes a while, so Studio gets closed in between.
    shop.restart();
    shop.simulator().state().look.firmware = Some("2.0.0".to_owned());
    shop.tick();
    next(&shop, CareStep::Update).unwrap();
    next(&shop, CareStep::GoOffline).unwrap();
    next(&shop, CareStep::Check).unwrap();
    let care = shop.view().care.unwrap().body;
    assert_eq!((care.step, care.checked), (CareStep::Check, false));
    assert!(care.problem.unwrap().contains("firmware 2.0.0"));
    shop.simulator().state().look.firmware = Some("1.0.0".to_owned());
    shop.tick();
    next(&shop, CareStep::Check).unwrap();
    let care = shop.view().care.unwrap().body;
    assert_eq!((care.checked, care.problem), (true, None));
    // It's only over once somebody saw that.
    assert_eq!(shop.start(print), Err(vec![Obstacle::Care]));
    next(&shop, CareStep::Check).unwrap();
    assert!(shop.view().care.is_none());
    assert_eq!(
        shop.printers().start_print(shop.printer, print, &basis),
        Err(vec![Obstacle::Changed])
    );
    shop.start(print).unwrap();
    shop.tick();
    assert_eq!(shop.starts(), 1);
}

#[test]
fn care_and_a_print_never_start_together() {
    let shop = Shop::new();
    let print = shop.queue();
    shop.start(print).unwrap();
    assert_eq!(
        shop.printers().begin_care(shop.printer),
        Err(Obstacle::OtherPrint)
    );
    shop.tick();
    shop.tick();
    assert_eq!(
        shop.printers().begin_care(shop.printer),
        Err(Obstacle::Busy)
    );
}

#[test]
fn the_queue_can_be_put_in_order() {
    let mut shop = Shop::new();
    let prints = [shop.queue(), shop.queue(), shop.queue()];
    let order = |shop: &Shop| -> Vec<RecordId> {
        shop.view().waiting.iter().map(|print| print.id).collect()
    };
    let [a, b, c] = prints;
    assert_eq!(order(&shop), [a, b, c]);
    let printers = shop.printers();
    printers.move_in_queue(shop.printer, c, false).unwrap();
    printers.move_in_queue(shop.printer, a, true).unwrap();
    // It can't go further than the end.
    printers.move_in_queue(shop.printer, b, true).unwrap();
    assert_eq!(order(&shop), [c, a, b]);
    shop.restart();
    assert_eq!(order(&shop), [c, a, b]);
    shop.printers().take_out(shop.printer, a).unwrap();
    assert_eq!(
        shop.printers().take_out(shop.printer, a),
        Err(Obstacle::NotWaiting)
    );
    // Before the printer has said anything, nobody knows which spools it has.
    let queue = shop
        .printers()
        .queue(shop.printer, shop.slice, vec![slot("A")], None);
    assert_eq!(queue, Err(vec![Obstacle::Connecting]));
    shop.tick();
    let d = shop.queue();
    assert_eq!(order(&shop), [c, b, d]);
}

#[test]
fn a_damaged_file_is_noticed_before_anything_is_sent() {
    let shop = Shop::new();
    let print = shop.queue();
    let folders = std::fs::read_dir(shop.folder.path().join("assets")).unwrap();
    for folder in folders {
        for file in std::fs::read_dir(folder.unwrap().path()).unwrap() {
            let path = file.unwrap().path();
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[40] ^= 1;
            std::fs::write(path, bytes).unwrap();
        }
    }
    shop.start(print).unwrap();
    shop.tick();
    let record = shop.print(print);
    assert_eq!(
        (record.stage, record.note),
        (Stage::NotSent, Some(Obstacle::File.to_string()))
    );
    let simulator = shop.simulator();
    assert!(simulator.state().starts.is_empty() && simulator.state().files.is_empty());
}

#[test]
fn printers_can_be_renamed_and_taken_away() {
    let mut shop = Shop::new();
    let (print, _) = shop.printing();
    assert!(shop.printers().rename(shop.printer, " \n ").is_err());
    shop.printers().rename(shop.printer, " Garage ").unwrap();
    assert_eq!(shop.view().record.name, "Garage");
    let other = shop.printers().add_simulator("Spare").unwrap();
    assert_eq!(shop.printers().list().len(), 2);
    assert_ne!(
        shop.printers().list()[1].record.serial,
        shop.view().record.serial
    );
    shop.printers().remove(shop.printer).unwrap();
    assert_eq!(shop.printers().list().len(), 1);
    assert_eq!(
        shop.printers().take_out(shop.printer, print),
        Err(Obstacle::Gone)
    );
    shop.restart();
    let left: Vec<_> = shop.printers().list().iter().map(|view| view.id).collect();
    assert_eq!(left, [other]);
}

#[test]
fn a_camera_that_fails_changes_nothing_else() {
    let shop = Shop::new();
    let (_, job) = shop.printing();
    assert!(shop.printers().picture(shop.printer).is_some());
    shop.simulator().state().look.camera = false;
    assert!(shop.printers().picture(shop.printer).is_none());
    shop.tick();
    shop.order(Action::Pause, &job, Doing::Printing).unwrap();
    let outcome = shop.view().order.unwrap().body.outcome;
    assert_eq!(outcome, None::<Outcome>);
}
