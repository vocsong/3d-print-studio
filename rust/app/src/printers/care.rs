//! Updating a printer, step by step. Studio holds everything else back until it's over.

use crate::{engine::Engine, theme};
use eframe::egui::{RichText, Ui};
use studio_printer::{View, records::CareStep};

const MANUAL: &str = "https://csm.bblcdn.com/hub/9425242c00344b0e801b6179f9a243aa.pdf";

/// What to do, and the button for when that's done.
fn words(step: CareStep) -> (&'static str, &'static str) {
    match step {
        CareStep::GoOnline => (
            "On the printer's screen, leave LAN Only mode. The manual says how.",
            "It's online",
        ),
        CareStep::Update => (
            "Update the printer on its own screen, and wait until that's done. If there's no update, \
             just go on.",
            "The update is done",
        ),
        CareStep::GoOffline => (
            "Set the printer back the way it was: LAN Only mode, and Developer Mode if you had that.",
            "It's back",
        ),
        CareStep::Check => (
            "Studio looks whether the printer is back and still the same.",
            "Check it",
        ),
        CareStep::Over => ("", ""),
    }
}

/// Returns what went wrong.
pub fn show(ui: &mut Ui, engine: &Engine, view: &View) -> Option<String> {
    let Some(care) = &view.care else {
        ui.weak("Before you update the printer, let Studio hold its prints back.");
        let begin = ui.button("Update the printer…").clicked();
        let begun = begin.then(|| engine.printers.begin_care(view.id));
        return begun?.err().map(|problem| problem.to_string());
    };
    let care = &care.body;
    let number = match care.step {
        CareStep::GoOnline => 1,
        CareStep::Update => 2,
        CareStep::GoOffline => 3,
        CareStep::Check | CareStep::Over => 4,
    };
    ui.weak(format!(
        "Step {number} of 4. Nothing prints until it's over."
    ));
    let (text, mut button) = words(care.step);
    ui.label(text);
    if care.step == CareStep::GoOnline {
        ui.hyperlink_to("The P2S manual", MANUAL);
    }
    if let Some(problem) = &care.problem {
        ui.colored_label(theme::WARNING, problem);
        button = "Check again";
    }
    if care.checked {
        ui.label(RichText::new("The printer is back.").color(theme::ACCENT));
        ui.label("Prints that were waiting still are. Start them when you like.");
        button = "Finish";
    }
    let done = ui.button(button).clicked();
    let next = done.then(|| engine.printers.go_on_with_care(view.id, care.step));
    next?.err().map(|problem| problem.to_string())
}
