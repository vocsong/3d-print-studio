//! What somebody who helps has to know, and nothing about the user. It isn't sent anywhere.

use crate::{
    Log,
    computer::{computer, free_space},
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write as _};
use studio_core::{Error, Record, Store};
use studio_printer::records::{Kind, PRINT, PRINTER, PrintRecord, PrinterRecord};
use studio_providers::{Connections, Service};

/// What only the window knows.
pub struct Seen {
    /// Such as `NVIDIA GeForce RTX 3060, Vulkan`.
    pub graphics: String,
    /// The version of Bambu Studio, if there's one that Studio can use.
    pub slicer: Option<String>,
}

/// Such as `1 project` or `12 projects`.
fn plural(count: u64, what: &str) -> String {
    let ending = if count == 1 { "" } else { "s" };
    format!("{count} {what}{ending}")
}

fn size(bytes: u64) -> String {
    match bytes as f64 / 1_048_576.0 {
        small if small < 1024.0 => format!("{small:.1} MB"),
        large => format!("{:.1} GB", large / 1024.0),
    }
}

/// Such as `3 ready, 1 waiting`.
fn counted(each: impl Iterator<Item = String>) -> String {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for one in each {
        *counts.entry(one).or_default() += 1;
    }
    let counts = counts.into_iter().map(|(what, n)| format!("{n} {what}"));
    let counts: Vec<_> = counts.collect();
    if counts.is_empty() {
        "none".to_owned()
    } else {
        counts.join(", ")
    }
}

/// `TakenOut` as `taken out`. The names of states are fixed, so they tell nothing.
fn words(state: &impl std::fmt::Debug) -> String {
    let mut text = String::new();
    for letter in format!("{state:?}").chars() {
        if letter.is_uppercase() && !text.is_empty() {
            text.push(' ');
        }
        text.extend(letter.to_lowercase());
    }
    text
}

pub fn report(
    store: &Store,
    connections: &Connections,
    log: &Log,
    seen: &Seen,
) -> Result<String, Error> {
    let totals = store.totals()?;
    let files = store.files()?;
    let bytes = files.iter().map(|(_, size)| size).sum();
    let unused = store.unused()?;
    let mut text = format!(
        "Vocs 3D Studio {}\n\nThere are no names, places, addresses or keys in this.\n\n",
        env!("CARGO_PKG_VERSION")
    );
    let mut line = |what: &str, about: String| {
        let _ = writeln!(text, "{what:<10} {about}");
    };
    line("Computer", computer());
    line("Graphics", seen.graphics.clone());
    let free = free_space(store.root());
    line(
        "Drive",
        free.map_or("?".to_owned(), |free| format!("{} free", size(free))),
    );
    line(
        "Library",
        format!(
            "{} with {}, {} of {}",
            plural(totals.projects, "project"),
            plural(totals.versions, "version"),
            plural(files.len() as u64, "file"),
            size(bytes)
        ),
    );
    line(
        "Unused",
        format!(
            "{} of {}",
            plural(unused.files as u64, "file"),
            size(unused.bytes)
        ),
    );
    line(
        "Database",
        format!("update {}, SQLite {}", totals.updates, totals.sqlite),
    );
    let mut jobs: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (kind, state, count) in &totals.jobs {
        // These are the only kinds that this Studio has.
        let kind = ["import", "slice"].into_iter().find(|known| known == kind);
        let states = jobs.entry(kind.unwrap_or("other")).or_default();
        states.push(format!("{count} {}", words(state)));
    }
    let jobs = jobs
        .iter()
        .map(|(kind, all)| format!("{kind}: {}", all.join(", ")));
    let jobs: Vec<_> = jobs.collect();
    line(
        "Jobs",
        if jobs.is_empty() {
            "none".to_owned()
        } else {
            jobs.join("; ")
        },
    );
    line(
        "Slicer",
        match &seen.slicer {
            Some(version) => format!("Bambu Studio {version}"),
            None => "none that Studio can use".to_owned(),
        },
    );
    let printers: Vec<Record<PrinterRecord>> = store.records(PRINTER, None)?;
    let there = printers.iter().filter(|printer| !printer.body.removed);
    let there = there.map(|printer| {
        let kind = match printer.body.kind {
            Kind::Simulator => "simulated",
            Kind::P2s(_) => "P2S",
        };
        let held = if printer.body.held { ", on hold" } else { "" };
        format!("{kind}{held}")
    });
    line("Printers", counted(there));
    let mut prints = Vec::new();
    for printer in &printers {
        let all: Vec<Record<PrintRecord>> = store.records(PRINT, Some(printer.id))?;
        prints.extend(all.iter().map(|print| words(&print.body.stage)));
    }
    line("Prints", counted(prints.into_iter()));
    let mut services = Vec::new();
    for service in [
        Service::Brave,
        Service::MyMiniFactory,
        Service::Chat,
        Service::Meshy,
    ] {
        let state = connections.get(service)?;
        services.push(format!(
            "{} {}",
            service.name(),
            if state.on { "on" } else { "off" }
        ));
    }
    line("Services", services.join(", "));
    let made: Vec<Record<Value>> = store.records("made", None)?;
    let known = [
        "waiting", "sending", "making", "fetching", "ready", "failed", "unclear",
    ];
    let made = made.iter().map(|one| {
        let state = one.body["state"].as_str();
        let state = known.into_iter().find(|known| state == Some(known));
        state.unwrap_or("other").to_owned()
    });
    line("Made", counted(made));

    text.push_str("\nWhat happened lately, in UTC:\n");
    let lines = log.lines();
    for line in &lines {
        let _ = writeln!(text, "{line}");
    }
    if lines.is_empty() {
        text.push_str("nothing\n");
    }
    Ok(text)
}
