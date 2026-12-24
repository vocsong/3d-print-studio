//! A printer that Studio can only listen to, such as a P2S.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use studio_core::{Changes, MemorySecrets, RecordId, Secret, SecretError, Secrets, Store};
use studio_printer::{
    Clock, Obstacle, Printers, View,
    link::{
        Abilities, Answer, Change, Contact, Declined, Doing, Link, Look, Picture, Receipt, Start,
    },
    records::{Address, CareStep, Kind, PrinterRecord},
};

const PIN: &str = "ab54a98ceb1f0ad2ab54a98ceb1f0ad2ab54a98ceb1f0ad2ab54a98ceb1f0ad2";
const OTHER_PIN: &str = "11111111111111112222222222222222AB54A98CEB1F0AD2ab54a98ceb1f0ad2";

/// A password store that can refuse.
#[derive(Default)]
struct Keys {
    kept: MemorySecrets,
    names: Mutex<Vec<String>>,
    refuses: AtomicBool,
}

impl Secrets for Keys {
    fn set(&self, name: &str, secret: &Secret) -> Result<(), SecretError> {
        if self.refuses.load(Ordering::Relaxed) {
            return Err(SecretError::NoAccess);
        }
        self.names.lock().unwrap().push(name.to_owned());
        self.kept.set(name, secret)
    }

    fn get(&self, name: &str) -> Result<Option<Secret>, SecretError> {
        self.kept.get(name)
    }

    fn delete(&self, name: &str) -> Result<(), SecretError> {
        self.names.lock().unwrap().retain(|known| known != name);
        self.kept.delete(name)
    }
}

impl Keys {
    /// Every code that's kept.
    fn all(&self) -> Vec<String> {
        let names = self.names.lock().unwrap();
        let codes = names
            .iter()
            .map(|name| self.kept.get(name).unwrap().unwrap());
        codes.map(|code| code.reveal().to_owned()).collect()
    }
}

struct Watched(Look);

impl Link for Watched {
    fn listen(&mut self) {}

    fn contact(&mut self) -> Contact {
        Contact::Ready(Box::new(self.0.clone()))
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

struct Room {
    keys: Arc<Keys>,
    /// Where each connection went.
    went: Arc<Mutex<Vec<Address>>>,
    firmware: Arc<Mutex<String>>,
    printers: Option<Printers>,
    /// Last, because it can only be deleted once nothing in it is open.
    folder: tempfile::TempDir,
}

impl Room {
    fn new() -> Self {
        let mut room = Self {
            folder: tempfile::tempdir().unwrap(),
            keys: Arc::default(),
            went: Arc::default(),
            firmware: Arc::new(Mutex::new("01.02.03.04".to_owned())),
            printers: None,
        };
        room.open();
        room
    }

    fn open(&mut self) {
        self.printers = None;
        let store = Arc::new(Store::open(self.folder.path()).unwrap());
        let clock: Clock = Arc::new(|| 1000.0);
        let (went, firmware) = (self.went.clone(), self.firmware.clone());
        let connect = Box::new(move |_, record: &PrinterRecord| {
            let Kind::P2s(address) = &record.kind else {
                panic!("{record:?}");
            };
            went.lock().unwrap().push(address.clone());
            Box::new(Watched(Look {
                at: 1000.0,
                serial: record.serial.clone(),
                model: "P2S".to_owned(),
                firmware: Some(firmware.lock().unwrap().clone()),
                doing: Some(Doing::Idle),
                job: None,
                trays: Vec::new(),
                all_trays: false,
                nozzle: None,
                plate: None,
                free: None,
                takes_files: false,
                takes_orders: false,
                camera: false,
                percent: None,
                minutes_left: None,
                bed_heat: None,
                nozzle_heat: None,
            })) as Box<dyn Link>
        });
        let (news, ended) = (
            Arc::new(|| {}),
            Arc::new(|_: &Changes<'_>, _, _: &_| Ok(())),
        );
        let keys = self.keys.clone();
        let printers = Printers::open_without_threads(store, keys, connect, clock, news, ended);
        self.printers = Some(printers.unwrap());
    }

    fn printers(&self) -> &Printers {
        self.printers.as_ref().unwrap()
    }

    fn add(&self, serial: &str, host: &str, pin: &str, code: &str) -> Result<RecordId, Obstacle> {
        let code = Secret::new(code.to_owned());
        self.printers().add_p2s("Garage", serial, host, pin, &code)
    }

    fn view(&self, id: RecordId) -> View {
        let mut views = self.printers().list().into_iter();
        views.find(|view| view.id == id).unwrap()
    }
}

#[test]
fn a_printer_is_kept_without_its_code() {
    let mut room = Room::new();
    let id = room
        .add(" 01p00a12 ", " Printer.Local ", PIN, "12345678")
        .unwrap();
    room.printers().tick(id);
    let view = room.view(id);
    let Kind::P2s(address) = &view.record.kind else {
        panic!("{:?}", view.record);
    };
    assert_eq!(&view.record.serial[..], "01P00A12");
    assert_eq!(
        (&address.host[..], &address.fingerprint[..]),
        ("printer.local", PIN)
    );
    assert_eq!(room.keys.all(), ["12345678"]);
    assert_eq!(
        room.keys.get(&address.secret).unwrap().unwrap().reveal(),
        "12345678"
    );
    assert!(view.fresh && view.abilities == Abilities::default());
    // It's nowhere in the library's own files.
    room.printers = None;
    for file in std::fs::read_dir(room.folder.path()).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes.windows(8).any(|part| part == b"12345678"),
                "{path:?}"
            );
        }
    }
    // The same one is there next time, and is reached in the same way.
    room.open();
    assert_eq!(room.view(id).record, view.record);
    let went = room.went.lock().unwrap();
    assert_eq!((went.len(), &went[0]), (2, &went[1]));
}

#[test]
fn what_cant_be_right_is_refused_and_leaves_nothing_behind() {
    let room = Room::new();
    for (serial, host, pin, code, expected) in [
        ("", "10.0.0.5", PIN, "1234", Obstacle::Serial),
        ("a b", "10.0.0.5", PIN, "1234", Obstacle::Serial),
        ("S1", "8.8.8.8", PIN, "1234", Obstacle::Address),
        ("S1", "", PIN, "1234", Obstacle::Address),
        ("S1", "10.0.0.5", "ab54", "1234", Obstacle::Fingerprint),
        ("S1", "10.0.0.5", PIN, "", Obstacle::Code),
        ("S1", "10.0.0.5", PIN, "12\n34", Obstacle::Code),
    ] {
        assert_eq!(room.add(serial, host, pin, code), Err(expected));
    }
    room.keys.refuses.store(true, Ordering::Relaxed);
    let refused = room.add("S1", "10.0.0.5", PIN, "1234").unwrap_err();
    assert!(
        matches!(&refused, Obstacle::Store(why) if why.contains("password store")),
        "{refused:?}"
    );
    room.keys.refuses.store(false, Ordering::Relaxed);
    assert!(room.printers().list().is_empty() && room.keys.all().is_empty());

    room.add("S1", "10.0.0.5", PIN, "1234").unwrap();
    assert_eq!(
        room.add("s1", "10.0.0.6", PIN, "5678"),
        Err(Obstacle::KnownPrinter)
    );
    assert_eq!(room.keys.all(), ["1234"]);
}

#[test]
fn it_can_be_reached_in_another_way_and_taken_away() {
    let room = Room::new();
    let id = room.add("S1", "10.0.0.5", PIN, "1234").unwrap();
    room.printers().tick(id);
    let before = room.view(id);
    let code = Secret::new("5678".to_owned());
    let printers = room.printers();
    let wrong = printers.set_address(id, "8.8.8.8", OTHER_PIN, &code);
    assert_eq!(wrong, Err(Obstacle::Address));
    assert_eq!(room.view(id).record, before.record);

    printers
        .set_address(id, "10.0.0.6", OTHER_PIN, &code)
        .unwrap();
    let after = room.view(id);
    // What it said before doesn't count any more.
    assert!(!after.fresh && after.contact == Contact::Connecting);
    assert_eq!(after.record.connection, before.record.connection + 1);
    assert_eq!(room.keys.all(), ["5678"]);
    printers.tick(id);
    assert!(room.view(id).fresh);
    let went = room.went.lock().unwrap().clone();
    let went: Vec<_> = went
        .iter()
        .map(|a| (&a.host[..], &a.fingerprint[..]))
        .collect();
    let pin = OTHER_PIN.to_lowercase();
    assert_eq!(went, [("10.0.0.5", PIN), ("10.0.0.6", &pin[..])]);

    printers.remove(id).unwrap();
    assert!(printers.list().is_empty() && room.keys.all().is_empty());
    assert_eq!(
        printers.set_address(id, "10.0.0.7", PIN, &code),
        Err(Obstacle::Gone)
    );
    assert!(room.keys.all().is_empty());
    // It can come back.
    room.add("S1", "10.0.0.5", PIN, "1234").unwrap();
}

#[test]
fn an_update_ends_once_the_printer_answers_again() {
    let room = Room::new();
    let id = room.add("S1", "10.0.0.5", PIN, "1234").unwrap();
    let printers = room.printers();
    printers.tick(id);
    printers.begin_care(id).unwrap();
    let step = || room.view(id).care.map(|care| care.body.step);
    for expected in [CareStep::GoOnline, CareStep::Update, CareStep::GoOffline] {
        assert_eq!(step(), Some(expected));
        printers.go_on_with_care(id, expected).unwrap();
    }
    assert_eq!(step(), Some(CareStep::Check));
    printers.tick(id);
    // Studio never could print with it, so there's nothing that an update can take away. The first
    // look says so, and the second one ends it.
    *room.firmware.lock().unwrap() = "09.09.09.09".to_owned();
    printers.go_on_with_care(id, CareStep::Check).unwrap();
    assert_eq!(room.view(id).care.unwrap().body.problem, None);
    printers.go_on_with_care(id, CareStep::Check).unwrap();
    assert_eq!(step(), None);
}
