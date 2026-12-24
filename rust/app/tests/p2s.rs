//! A P2S that Studio listens to. The printer is made up, and nothing goes over the network.

mod common;

use common::*;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use studio_app::{Engine, LookAt, Reach};
use studio_core::{MemorySecrets, Secrets, Store};
use studio_printer::{
    Clock, Connect,
    link::{
        Abilities, Answer, Change, Contact, Declined, Doing, Link, Look, Picture, Receipt, Start,
        Trouble,
    },
    p2s::Certificate,
    records::{Address, Kind, PrinterRecord},
};

const SERIAL: &str = "01P00A12";
const CODE: &str = "87654321";
/// Where the user's printer is, and where somebody else's is.
const HERE: &str = "192.168.1.20";
const THERE: &str = "192.168.1.21";

fn now() -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap().as_secs_f64()
}

/// Says the same thing over and over, and can't do anything.
struct Watched(PrinterRecord);

impl Link for Watched {
    fn listen(&mut self) {}

    fn contact(&mut self) -> Contact {
        Contact::Ready(Box::new(Look {
            at: now(),
            serial: self.0.serial.clone(),
            model: "P2S".to_owned(),
            firmware: Some("01.02.03.04".to_owned()),
            doing: Some(Doing::Printing),
            job: None,
            trays: Vec::new(),
            all_trays: false,
            nozzle: None,
            plate: None,
            free: None,
            takes_files: false,
            takes_orders: false,
            camera: false,
            percent: Some(41.0),
            minutes_left: Some(12),
            bed_heat: Some(64.5),
            nozzle_heat: Some(219.0),
        }))
    }

    fn abilities(&self, _: &Contact) -> Abilities {
        Abilities::default()
    }

    fn send_file(&mut self, _: &[u8], _: &str) -> Result<Receipt, Declined> {
        panic!("nothing is ever sent")
    }

    fn start(&mut self, _: &Start) -> Result<Answer, Declined> {
        panic!("nothing is ever started")
    }

    fn change(&mut self, _: &Change) -> Result<Answer, Declined> {
        panic!("nothing is ever changed")
    }

    fn picture(&mut self) -> Option<Picture> {
        None
    }
}

struct Network {
    went: Arc<Mutex<Vec<Address>>>,
    codes: Arc<MemorySecrets>,
}

impl Network {
    /// The code that a connection was made with.
    fn code(&self, connection: usize) -> Option<String> {
        let name = self.went.lock().unwrap()[connection].secret.clone();
        let code = self.codes.get(&name).unwrap();
        code.map(|code| code.reveal().to_owned())
    }
}

fn open_there(folder: &Path) -> (Window, Network) {
    let network = Network {
        went: Arc::default(),
        codes: Arc::default(),
    };
    let (went, codes) = (network.went.clone(), network.codes.clone());
    let (mut window, _) = open_with(folder, move |store, worker, wake| {
        let connect: Connect = Box::new(move |_, record| {
            let Kind::P2s(address) = &record.kind else {
                panic!("{record:?}");
            };
            went.lock().unwrap().push(address.clone());
            Box::new(Watched(record.clone()))
        });
        let look_at: LookAt = Arc::new(|host| {
            let (print, name) = match host {
                HERE => ("ab54a98c", SERIAL),
                THERE => ("11112222", "01P00B34"),
                _ => return Err(Trouble::Unreachable),
            };
            Ok(Certificate {
                fingerprint: print.repeat(8),
                name: Some(name.to_owned()),
            })
        });
        let clock: Clock = Arc::new(now);
        let reach = Reach {
            connect,
            web: Arc::new(NoWeb),
            secrets: codes,
            look_at,
            clock,
        };
        let nowhere = std::env::temp_dir().join("no slicer here");
        Engine::start(store, worker, Some(nowhere), wake)?.with_reach(reach)
    });
    window.run_steps(3);
    (window, network)
}

/// Fills in the form, up to the point where the user has to be sure.
fn look_for(window: &mut Window, host: &str) {
    type_into(window, "Address", host);
    click(window, "Look for the printer");
    wait_until(window, |window| !says(window, "Looking who answers"));
}

fn add(window: &mut Window) {
    click(window, "Printers");
    click(window, "Add a printer");
    pick(window, "A Bambu Lab P2S, to watch");
    type_into(window, "Name", "Garage");
    type_into(window, "Serial number", SERIAL);
    type_into(window, "Access code", CODE);
    look_for(window, HERE);
    click(window, "This is my printer");
    click(window, "Add the P2S");
    wait_until(window, |window| says(window, "Garage: Printing, 41%"));
}

/// The code isn't anywhere on the screen, also not for screen readers.
fn is_hidden(window: &Window) -> bool {
    let root = window.root();
    let mut all = root.children_recursive();
    all.all(|node| {
        let node = node.accesskit_node();
        let texts = [node.label(), node.value(), node.description()];
        texts.into_iter().flatten().all(|text| !text.contains(CODE))
    })
}

#[test]
fn a_p2s_is_only_added_once_the_user_is_sure() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, network) = open_there(folder.path());
    click(&mut window, "Printers");
    click(&mut window, "Add a printer");
    pick(&mut window, "A Bambu Lab P2S, to watch");
    type_into(&mut window, "Serial number", SERIAL);
    type_into(&mut window, "Access code", CODE);
    assert!(is_hidden(&window));
    assert!(!can_click(&window, "Add the P2S"));

    // Nobody is there, and then it's somebody else's.
    look_for(&mut window, "192.168.1.99");
    assert!(says(&window, "It doesn't answer."));
    look_for(&mut window, THERE);
    assert!(says(
        &window,
        "01P00B34 answers there. That isn't the serial number"
    ));
    shot(&mut window, "p2s-another");
    click(&mut window, "This is my printer");
    assert!(can_click(&window, "Add the P2S"));
    // What was true for one address says nothing about another one.
    type_into(&mut window, "Address", HERE);
    assert!(!can_click(&window, "Add the P2S") && !says(&window, "answers there"));
    look_for(&mut window, HERE);
    assert!(says(&window, "That's the serial number you filled in."));
    let line = "ab54a98c ab54a98c ab54a98c ab54a98c";
    assert_eq!(window.query_all_by_label(line).count(), 2);
    assert!(!can_click(&window, "Add the P2S"));
    click(&mut window, "This is my printer");
    shot(&mut window, "p2s-add");
    assert!(network.went.lock().unwrap().is_empty());
    click(&mut window, "Add the P2S");

    wait_until(&mut window, |window| says(window, "P2S: Printing, 41%"));
    shot(&mut window, "p2s-printing");
    assert!(says(
        &window,
        "Studio can't send prints to this printer yet."
    ));
    assert!(says(&window, "Studio only listens to this printer."));
    for button in ["Pause", "Stop…", "Go on", "Fill in what's missing…"] {
        assert!(!says(&window, button), "{button}");
    }
    let went = network.went.lock().unwrap().clone();
    assert_eq!((went.len(), &went[0].host[..]), (1, HERE));
    assert_eq!(went[0].fingerprint, "ab54a98c".repeat(8));
    assert_eq!(network.code(0).as_deref(), Some(CODE));
    assert!(is_hidden(&window));
}

#[test]
fn the_connection_can_be_changed_and_taken_away() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, network) = open_there(folder.path());
    add(&mut window);
    click_there(&mut window, "Change the connection…");
    window.get_by_label("How Studio gets to Garage");
    // The printer got a new address and a new code.
    assert!(!can_click(&window, "Use this"));
    type_into(&mut window, "Access code", "11223344");
    look_for(&mut window, THERE);
    click(&mut window, "This is my printer");
    shot(&mut window, "p2s-change");
    click(&mut window, "Use this");
    wait_until(&mut window, |window| says(window, &format!("At {THERE}")));
    assert_eq!(network.code(1).as_deref(), Some("11223344"));
    assert_eq!(network.code(0), None, "the old code is gone");
    wait_until(&mut window, |window| says(window, "Garage: Printing, 41%"));

    click_there(&mut window, "Take away…");
    click(&mut window, "Take it away");
    wait_until(&mut window, |window| {
        says(window, "There's no printer yet.")
    });
    assert_eq!(network.code(1), None);
}

#[test]
fn a_sliced_plate_isnt_offered_to_a_printer_that_cant_take_it() {
    let (folder, window, _) = with_model("cube-binary.stl");
    drop(window);
    slice_plate(&Store::open(folder.path()).unwrap());
    let (mut window, _) = open_there(folder.path());
    add(&mut window);
    click(&mut window, "Library");
    click(&mut window, "Open cube-binary");
    click(&mut window, "Slice");
    click(&mut window, "Print it");
    window.get_by_label("On Garage");
    assert!(says(
        &window,
        "Save the sliced file and open it in Bambu Studio."
    ));
    assert!(!can_click(&window, "Put it in the queue"));
}
