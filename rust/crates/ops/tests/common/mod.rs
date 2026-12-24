//! A library with one of everything that matters when it's looked after.

// Each test file is built on its own and doesn't use everything here.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use studio_core::{MemorySecrets, Secret, Secrets as _, Store};
use studio_printer::records::{
    Address, Facts, Kind, PRINT, PRINTER, PrintRecord, PrinterRecord, Spools, Stage,
};
use studio_providers::{Connections, Service};

pub const KEY: &str = "msy-made-up-0123456789";
pub const CODE: &str = "87654321";

/// A library with one of everything that matters here.
pub fn library(folder: &Path, title: &str) -> (Arc<Store>, Arc<MemorySecrets>) {
    let store = Arc::new(Store::open(folder).unwrap());
    let secrets = Arc::new(MemorySecrets::default());
    let connections = Connections::new(store.clone(), secrets.clone());
    let key = Secret::new(KEY.to_owned());
    for service in [Service::Meshy, Service::Brave] {
        connections.turn_on(service, Some(&key)).unwrap();
    }
    secrets
        .set("printer-1", &Secret::new(CODE.to_owned()))
        .unwrap();
    let file = store
        .stage(&mut title.as_bytes(), "a.stl", "original")
        .unwrap();
    let large = vec![5; 700_000];
    let large = store.stage(&mut &large[..], "b.stl", "mesh").unwrap();
    store
        .save(|c| {
            c.create_project(title, &json!({"title": title}), &json!({}))?;
            // The same file twice is one file.
            for staged in [&file, &large, &file] {
                c.add_asset(staged)?;
            }
            c.queue_job("import", &json!({}))?;
            let printer = PrinterRecord {
                name: "Workshop".to_owned(),
                kind: Kind::P2s(Address {
                    host: "192.168.1.20".to_owned(),
                    fingerprint: "ab".repeat(32),
                    secret: "printer-1".to_owned(),
                }),
                serial: "01P00A12".to_owned(),
                connection: 1,
                facts: Facts::default(),
                spools: Spools::default(),
                held: false,
                removed: false,
            };
            let printer = c.add_record(PRINTER, None, &printer)?;
            c.add_record(PRINT, Some(printer), &print())?;
            for state in ["waiting", "sending", "making", "ready", "unclear"] {
                c.add_record("made", None, &made(state))?;
            }
            Ok(())
        })
        .unwrap();
    (store, secrets)
}

pub fn print() -> PrintRecord {
    PrintRecord {
        name: "Plate 1 of Lamp".to_owned(),
        slice: 1,
        file: 1,
        sha256: "ab".repeat(32),
        size: 3,
        materials: vec!["PLA".to_owned()],
        nozzle: 0.4,
        plate: "Textured PEI Plate".to_owned(),
        trays: Vec::new(),
        spools: 1,
        stage: Stage::Waiting,
        note: None,
        turn: 1,
        job: None,
        until: None,
        receipt: None,
        ordered: None,
        seen: None,
        result: None,
        again: None,
    }
}

/// Something that Meshy makes, in this state.
pub fn made(state: &str) -> Value {
    json!({
        "wanted": {"from": "words", "words": "An owl", "maker": "meshy-7.5", "colours": false},
        "state": state, "credits": 20, "used": null, "reserved": 20, "task": "task-1", "percent": 0,
        "ordered": 1_798_107_630, "finished": null, "key": "service-meshy-1", "version": "1",
        "note": null, "model": null, "picture": null, "failures": 0, "next": 0, "looking": false,
    })
}
