//! How printers and prints are talked about.

use crate::{text::ago_seconds, theme};
use eframe::egui::{Color32, Sense, Ui, vec2};
use studio_printer::{
    View,
    link::{Contact, Doing, Place, Tray},
    records::{PrintRecord, Seen, Stage, Verdict},
};

pub fn doing(doing: Doing) -> &'static str {
    match doing {
        Doing::Idle => "Not printing",
        Doing::Preparing => "Getting ready",
        Doing::Printing => "Printing",
        Doing::Paused => "Paused",
        Doing::Finished => "Finished",
        Doing::Failed => "Failed",
        Doing::Cancelled => "Stopped",
    }
}

/// What a printer is up to, or why nobody knows.
pub fn state(view: &View) -> String {
    match &view.contact {
        Contact::Connecting => "Connecting…".to_owned(),
        Contact::Lost(_) | Contact::Refused(_) => "Not reachable".to_owned(),
        Contact::Ready(_) if !view.fresh => "No news".to_owned(),
        Contact::Ready(look) => look
            .doing
            .map_or_else(|| "It doesn't say".to_owned(), |now| doing(now).to_owned()),
    }
}

/// The name of what's on the printer now.
pub fn job(view: &View) -> Option<String> {
    let Contact::Ready(look) = &view.contact else {
        return None;
    };
    let job = look.job.as_ref().filter(|_| view.fresh)?;
    let ours = view
        .prints
        .iter()
        .find(|print| print.body.job.as_ref() == Some(&job.id));
    Some(ours.map_or_else(
        || "A print that didn't come from here".to_owned(),
        |print| print.body.name.clone(),
    ))
}

/// How far a print got, for a list.
pub fn how_far(print: &PrintRecord) -> String {
    match print.stage {
        Stage::Waiting => "In the queue".to_owned(),
        Stage::TakenOut => "Taken out of the queue".to_owned(),
        Stage::Sending | Stage::Sent => "On its way to the printer".to_owned(),
        Stage::Starting | Stage::Accepted => "About to start".to_owned(),
        Stage::Unclear => "Nobody knows whether it started".to_owned(),
        Stage::NotSent => "It wasn't sent".to_owned(),
        Stage::NotStarted => "It never started".to_owned(),
        Stage::Seen => print.seen.map_or_else(String::new, seen),
    }
}

pub fn seen(seen: Seen) -> String {
    let when = ago_seconds(seen.at);
    if seen.lost {
        format!("Ended, but Studio didn't see how. Last seen {when}")
    } else if seen.doing.is_busy() {
        doing(seen.doing).to_owned()
    } else {
        format!("{} {when}", doing(seen.doing))
    }
}

pub fn verdict(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Good => "Good",
        Verdict::CouldBeBetter => "Could be better",
        Verdict::Bad => "Bad",
    }
}

/// A small square in the spool's colour.
pub fn swatch(ui: &mut Ui, colour: Option<[u8; 3]>) {
    let (place, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
    let fill = colour.map_or(Color32::TRANSPARENT, |[r, g, b]| Color32::from_rgb(r, g, b));
    ui.painter().rect(
        place,
        4.0,
        fill,
        eframe::egui::Stroke::new(1.0, theme::MUTED),
        eframe::egui::StrokeKind::Inside,
    );
}

/// The spools of a printer, as it told them last.
pub fn trays(view: &View) -> &[Tray] {
    view.record.spools.trays.as_deref().unwrap_or_default()
}

pub fn colour_of(view: &View, place: &Place) -> Option<[u8; 3]> {
    trays(view).iter().find(|tray| tray.place == *place)?.colour
}
