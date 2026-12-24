//! Printing with a simulated printer, the way a person would.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::Queryable as _;
use std::{
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use studio_app::{Engine, Reach};
use studio_core::{MemorySecrets, Store};
use studio_printer::{
    Clock, Connect,
    link::{Action, Doing, Trouble},
    simulator::Simulator,
};

const PLATE: &str = "Plate 1 of cube-binary";

/// What the printer is doing can be on the screen more than once.
fn wait_until_it_is(window: &mut Window, doing: &str) {
    wait_until(window, |window| {
        window.query_all_by_label(doing).next().is_some()
    });
}

/// A printer whose prints only end when the test says so.
type Printer = Arc<Mutex<Option<Simulator>>>;

fn with_printer(folder: &std::path::Path) -> (Window, Printer) {
    let printer = Printer::default();
    let kept = printer.clone();
    let (mut window, _) = open_with(folder, move |store, worker, wake| {
        let clock: Clock = Arc::new(|| {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            now.unwrap().as_secs_f64()
        });
        let simulated = clock.clone();
        let connect: Connect = Box::new(move |_, record| {
            let new = || Simulator::new(&record.serial, None, simulated.clone());
            let mut kept = kept.lock().unwrap();
            Box::new(kept.get_or_insert_with(new).clone())
        });
        let nowhere = std::env::temp_dir().join("no slicer here");
        let reach = Reach {
            connect,
            web: Arc::new(NoWeb),
            secrets: Arc::new(MemorySecrets::default()),
            look_at: Arc::new(|_| Err(Trouble::Unreachable)),
            clock,
        };
        Engine::start(store, worker, Some(nowhere), wake)?.with_reach(reach)
    });
    window.run_steps(3);
    (window, printer)
}

fn simulator(printer: &Printer) -> Simulator {
    printer.lock().unwrap().clone().unwrap()
}

/// A cube that's sliced, a printer, and the print in its queue.
fn queued() -> (tempfile::TempDir, Window, Printer) {
    let (folder, window, _) = with_model("cube-binary.stl");
    drop(window);
    slice_plate(&Store::open(folder.path()).unwrap());
    let (mut window, printer) = with_printer(folder.path());
    click(&mut window, "Printers");
    window.get_by_label("There's no printer yet.");
    click(&mut window, "Add a printer");
    type_into(&mut window, "Name", "Workshop");
    click(&mut window, "Add the simulator");
    wait_until_it_says(&mut window, "Not printing");
    window.get_by_label("Nothing. Slice a plate, then print it from there.");

    click(&mut window, "Library");
    click(&mut window, "Open cube-binary");
    open_slicing(&mut window);
    click(&mut window, "Print it");
    window.get_by_label(&format!("Print {PLATE}"));
    window.get_by_label("On Workshop");
    // Only spools with the right material are offered.
    assert!(says(&window, "AMS 1, slot B") && !says(&window, "AMS 1, slot C"));
    assert!(!can_click(&window, "Put it in the queue"));
    pick(&mut window, "AMS 1, slot B");
    shot(&mut window, "print-where");
    click(&mut window, "Put it in the queue");
    wait_until_it_says(&mut window, "PLA from AMS 1, slot B");
    (folder, window, printer)
}

fn start(window: &mut Window) {
    click(window, &format!("Start… {PLATE}"));
    click(window, "The plate is clear and clean");
    click(window, "The spool is the one that's shown here");
    click(window, "Start printing");
}

#[test]
fn a_plate_is_printed_from_the_queue() {
    let (_folder, mut window, printer) = queued();
    shot(&mut window, "printer-waiting");
    click(&mut window, &format!("Start… {PLATE}"));
    window.get_by_label(&format!("Start {PLATE} on Workshop?"));
    window.get_by_label("It takes about 1 min.");
    // Studio can't see the plate, so somebody has to say that they looked.
    assert!(!can_click(&window, "Start printing"));
    click(&mut window, "The plate is clear and clean");
    assert!(!can_click(&window, "Start printing"));
    click(&mut window, "The spool is the one that's shown here");
    assert!(can_click(&window, "Start printing"));
    shot(&mut window, "printer-start");
    click(&mut window, "Start printing");
    wait_until_it_is(&mut window, "Printing");
    window.get_by_label("Nothing. Slice a plate, then print it from there.");
    {
        let simulator = simulator(&printer);
        let mut state = simulator.state();
        assert_eq!(state.starts.len(), 1);
        (state.look.percent, state.look.minutes_left) = (Some(45.0), Some(12));
    }
    wait_until_it_says(&mut window, "Workshop: Printing, 45%");
    shot(&mut window, "printer-printing");

    click(&mut window, "Pause");
    wait_until_it_is(&mut window, "Paused");
    click(&mut window, "Go on");
    wait_until_it_is(&mut window, "Printing");
    click(&mut window, "Stop…");
    shot(&mut window, "printer-stop");
    click(&mut window, "Let it print");
    click(&mut window, "Stop…");
    click(&mut window, "Stop it");
    wait_until_it_says(&mut window, "Stopped just now");
    let actions: Vec<_> = {
        let simulator = simulator(&printer);
        let state = simulator.state();
        state.changes.iter().map(|change| change.action).collect()
    };
    assert_eq!(actions, [Action::Pause, Action::Resume, Action::Stop]);
    click_there(&mut window, &format!("{PLATE} turned out: Could be better"));
    shot(&mut window, "printer-stopped");

    // It's in the history too, and can be printed again from there.
    click(&mut window, "History");
    click(&mut window, "Prints");
    wait_until_it_says(&mut window, "Workshop: Stopped just now");
    shot(&mut window, "history-prints");
    click(&mut window, &format!("Print {PLATE} again"));
    pick(&mut window, "AMS 1, slot A");
    click(&mut window, "Put it in the queue");
    wait_until_it_says(&mut window, "PLA from AMS 1, slot A");
}

#[test]
fn what_a_printer_does_is_said_while_the_user_is_away() {
    let (_folder, mut window, printer) = queued();
    start(&mut window);
    wait_until_it_is(&mut window, "Printing");
    let set = |doing: Doing| simulator(&printer).state().look.doing = Some(doing);
    let nothing = Vec::<String>::new();
    // Long enough for a message that shouldn't come.
    let wait = |window: &mut Window| {
        for _ in 0..10 {
            window.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait(&mut window);
    assert_eq!(told(&window), nothing);
    look_away(&mut window, true);
    set(Doing::Paused);
    wait_until_it_is(&mut window, "Paused");
    let paused = format!("Workshop is paused: It waits with this: {PLATE}.");
    assert_eq!(wait_until_told(&mut window), [paused]);
    set(Doing::Printing);
    wait_until_it_is(&mut window, "Printing");
    assert_eq!(told(&window), nothing);

    // Whoever doesn't want that turns it off.
    let choice = "Tell me when I'm in another program and something is done or needs me";
    click(&mut window, "Settings");
    click_there(&mut window, "Show me one");
    assert_eq!(
        told(&window),
        ["Vocs 3D Studio: This is what it looks like."]
    );
    shot(&mut window, "settings-messages");
    click_there(&mut window, choice);
    click(&mut window, "Printers");
    set(Doing::Paused);
    wait_until_it_is(&mut window, "Paused");
    wait(&mut window);
    assert_eq!(told(&window), nothing);
    set(Doing::Printing);
    wait_until_it_is(&mut window, "Printing");
    click(&mut window, "Settings");
    click_there(&mut window, choice);
    click(&mut window, "Printers");

    // Whoever looks at Studio sees it there.
    look_away(&mut window, false);
    set(Doing::Paused);
    wait_until_it_is(&mut window, "Paused");
    wait(&mut window);
    look_away(&mut window, true);
    assert_eq!(told(&window), nothing);
    set(Doing::Finished);
    wait_until_it_says(&mut window, "Finished just now");
    let done = format!("Workshop is done: {PLATE}");
    assert_eq!(wait_until_told(&mut window), [done]);
}

/// Fills in the form for a spool. Whatever isn't given stays.
fn fill_in(window: &mut Window, name: &str, now: &str, cost: &str) {
    type_into(window, "What you call it", name);
    set_number(window, "On it now", now);
    set_number(window, "It cost", cost);
}

#[test]
fn a_print_takes_its_filament_from_the_spool_that_is_there() {
    let (folder, mut window, printer) = queued();
    click(&mut window, "Note which spool is in AMS 1, slot B");
    fill_in(&mut window, "White from the sale", "0.2", "25");
    shot(&mut window, "filament-form");
    click(&mut window, "Save");
    // Now there's a list to choose from.
    let there = |window: &Window, slot: &str| {
        let label = format!("Spool in AMS 1, slot {slot}");
        let list = window.get_by_role_and_label(Role::ComboBox, &label);
        list.value().unwrap_or_default()
    };
    wait_until(&mut window, |window| {
        window.query_by_label("Spool in AMS 1, slot B").is_some()
    });
    assert_eq!(there(&window, "B"), "White from the sale, 0 g left");
    assert_eq!(there(&window, "A"), "Not noted");
    // The one with PETG has none that fits.
    window.get_by_label("Note which spool is in AMS 1, slot C");
    shot(&mut window, "filament-printer");

    // It probably isn't enough, and that's said before it's in the queue.
    click(&mut window, "Library");
    click(&mut window, "Open cube-binary");
    open_slicing(&mut window);
    click(&mut window, "Print it");
    pick(&mut window, "AMS 1, slot B");
    assert!(says(
        &window,
        "There may be too little on that spool: it has about 0 g"
    ));
    pick(&mut window, "AMS 1, slot A");
    assert!(!says(&window, "There may be too little"));
    press_last(&mut window, "Close");
    click(&mut window, "Printers");
    start(&mut window);
    wait_until_it_is(&mut window, "Printing");
    simulator(&printer).state().end(Doing::Finished);
    wait_until_it_says(&mut window, "Finished just now");

    click(&mut window, "History");
    click(&mut window, "Prints");
    wait_until_it_says(&mut window, "It would have taken 0.3 g of PLA, SGD 0.01");
    shot(&mut window, "filament-history");
    press(&mut window, "Filament");
    window.get_by_label("White from the sale");
    assert!(says(&window, "PLA, 0 of 1,000 g left") && says(&window, "In Workshop, AMS 1, slot B"));
    // The printer isn't real, so that doesn't count.
    assert!(!says(&window, "This month"));
    click(&mut window, "Change White from the sale");
    click(&mut window, "It's used up");
    click(&mut window, "Save");
    assert!(!says(&window, "White from the sale"));
    click(&mut window, "Show the ones that are used up (1)");
    window.get_by_label("White from the sale");
    drop(window);
    let store = Store::open(folder.path()).unwrap();
    let spool = studio_ops::filament::spools(&store).unwrap().remove(0).body;
    assert_eq!((spool.left, spool.price, spool.empty), (0.2, 25.0, true));
}

#[test]
fn what_was_printed_elsewhere_can_be_noted() {
    let (_folder, mut window, printer) = queued();
    // The printer shows a print that somebody started on it.
    {
        let simulator = simulator(&printer);
        let mut state = simulator.state();
        state.look.job = Some(studio_printer::link::Job {
            id: "other".to_owned(),
            sure: true,
            mark: None,
        });
        state.look.doing = Some(Doing::Printing);
    }
    wait_until_it_is(&mut window, "Printing");
    simulator(&printer).state().look.doing = Some(Doing::Finished);
    wait_until_it_says(&mut window, "Finished just now");
    click(&mut window, "History");
    click(&mut window, "Prints");
    window.get_by_label("A print that didn't come from here");
    click(&mut window, "Say what it was…");
    window.get_by_label("What was this print?");
    shot(&mut window, "filament-what");
    click(&mut window, "Save");
    // It has a name now, and counts.
    wait_until_it_says(&mut window, "0.3 g of PLA");
    window.get_by_label(PLATE);
    click(&mut window, &format!("It wasn't {PLATE}"));
    window.get_by_label("A print that didn't come from here");

    // And one that no printer showed at all.
    click(&mut window, "Library");
    click(&mut window, "Open cube-binary");
    open_slicing(&mut window);
    click(&mut window, "I printed it…");
    window.get_by_label("You printed this");
    click(&mut window, "Spool");
    click(&mut window, "Another one…");
    fill_in(&mut window, "Black", "300", "20");
    click(&mut window, "Save");
    click(&mut window, "Spool");
    click(&mut window, "Black, 300 g left");
    click(&mut window, "Save");
    press(&mut window, "Filament");
    assert!(says(&window, "PLA, 300 of 1,000 g left"));
    assert!(says(&window, "This month") && says(&window, "SGD 0.01"));
    shot(&mut window, "filament");
    click(&mut window, "History");
    click(&mut window, "Prints");
    window.get_by_label("You printed it just now");
    click(&mut window, &format!("Take it back: {PLATE}"));
    assert!(!says(&window, "You printed it"));
}

#[test]
fn anything_new_about_the_printer_means_looking_again() {
    let (_folder, mut window, printer) = queued();
    click(&mut window, &format!("Start… {PLATE}"));
    click(&mut window, "The plate is clear and clean");
    click(&mut window, "The spool is the one that's shown here");
    assert!(can_click(&window, "Start printing"));
    // Somebody else prints something in the meantime.
    simulator(&printer).state().start_elsewhere("other");
    wait_until_it_says(
        &mut window,
        "Something about the printer changed. Look again.",
    );
    assert!(says(
        &window,
        "The printer is busy. A paused print still counts."
    ));
    assert!(!can_click(&window, "Start printing"));
    shot(&mut window, "printer-start-changed");
    simulator(&printer).state().end(Doing::Finished);
    wait_until(&mut window, |window| !says(window, "The printer is busy."));
    assert!(!can_click(&window, "Start printing"));
    click(&mut window, "Not now");

    // Another spool in the slot that was chosen.
    simulator(&printer).state().look.trays[1].spool = Some("new".to_owned());
    wait_until_it_says(
        &mut window,
        "The spools changed since you chose them for this print.",
    );
    click(&mut window, &format!("Spools {PLATE}"));
    pick(&mut window, "AMS 1, slot A");
    click(&mut window, "Use these");
    wait_until_it_says(&mut window, "PLA from AMS 1, slot A");
    assert!(!says(&window, "The spools changed"));
    assert_eq!(simulator(&printer).state().starts.len(), 0);
}

#[test]
fn an_unclear_start_waits_for_somebody_to_look() {
    let (folder, mut window, printer) = queued();
    {
        // Neither an answer nor any news comes back.
        let simulator = simulator(&printer);
        let mut state = simulator.state();
        (state.loses_answers, state.silent) = (true, true);
    }
    start(&mut window);
    wait_until_it_says(&mut window, "Workshop needs you");
    {
        // The order arrived, but the printer forgot about it, as if its power went off.
        let simulator = simulator(&printer);
        let mut state = simulator.state();
        assert_eq!(state.starts.len(), 1);
        (state.look.doing, state.look.job) = (Some(Doing::Idle), None);
        state.silent = false;
    }
    assert!(!can_click(&window, "It didn't start"));
    shot(&mut window, "printer-unclear");
    // It's still unclear after a restart.
    drop(window);
    let (mut window, _) = with_printer(folder.path());
    click(&mut window, "Printers");
    wait_until_it_says(&mut window, "Not printing");
    window.get_by_label(&format!("Did {PLATE} start?"));
    click(&mut window, "I looked at the printer and its plate");
    click(&mut window, "It didn't start. Queue it again");
    wait_until_it_says(&mut window, "It never started");
    assert!(!says(&window, "Did "));
    window.get_by_label(&format!("Start… {PLATE}"));
    assert_eq!(simulator(&printer).state().starts.len(), 1);
}

#[test]
fn care_goes_step_by_step() {
    let (_folder, mut window, printer) = queued();
    click_there(&mut window, "Update the printer…");
    for button in ["It's online", "The update is done", "It's back"] {
        wait_until(&mut window, |window| {
            window.query_by_label(button).is_some()
        });
        click_there(&mut window, button);
    }
    simulator(&printer).state().look.firmware = Some("2.0.0".to_owned());
    wait_until_it_says(&mut window, "firmware 2.0.0");
    click_there(&mut window, "Check it");
    wait_until_it_says(&mut window, "The printer has firmware 2.0.0 now");
    shot(&mut window, "printer-care");
    click(&mut window, &format!("Start… {PLATE}"));
    window.get_by_label("The printer's care isn't finished yet.");
    click(&mut window, "Not now");
    simulator(&printer).state().look.firmware = Some("1.0.0".to_owned());
    wait_until_it_says(&mut window, "firmware 1.0.0");
    click_there(&mut window, "Check again");
    wait_until_it_says(&mut window, "The printer is back.");
    click_there(&mut window, "Finish");
    wait_until_it_says(&mut window, "Before you update the printer");
}

#[test]
fn what_the_printer_does_not_know_can_be_filled_in() {
    let (_folder, mut window, printer) = queued();
    {
        let simulator = simulator(&printer);
        let mut state = simulator.state();
        (state.look.nozzle, state.look.plate) = (None, None);
    }
    wait_until_it_says(&mut window, "Nozzle: Unknown");
    click(&mut window, &format!("Start… {PLATE}"));
    assert!(says(
        &window,
        "This print needs a 0.4 mm nozzle, and the printer doesn't say"
    ));
    click(&mut window, "Not now");
    click_there(&mut window, "Fill in what's missing…");
    window
        .get_by_role_and_label(Role::ComboBox, "AMS 1, slot D")
        .click();
    window.run_steps(4);
    let option = window.get_all_by_label("PETG").last().unwrap();
    option.click();
    window.run_steps(4);
    set_number(&mut window, "AMS 1, slot D: PETG", "640");
    assert!(!can_click(&window, "Save"));
    click(&mut window, "I looked at the printer");
    shot(&mut window, "printer-fill-in");
    click(&mut window, "Save");
    wait_until_it_says(&mut window, "Nozzle: 0.4 mm");
    window.get_by_label("Plate: Textured PEI Plate");
    window.get_by_label("About 640 g left");
    assert!(!says(&window, "Unknown"));
    shot(&mut window, "printer-filled-in");

    click_there(&mut window, "Look at the plate");
    wait_until(&mut window, |window| {
        window.query_by_label("What the camera sees").is_some()
    });
    window.get_by_label("Look again").scroll_to_me();
    window.run_steps(8);
    shot(&mut window, "printer-camera");
}

#[test]
fn printers_that_are_gone_are_said_to_be() {
    let (_folder, mut window, printer) = queued();
    simulator(&printer).state().trouble = Some(studio_printer::link::Trouble::Unreachable);
    wait_until_it_says(&mut window, "Not reachable");
    shot(&mut window, "printer-gone");
    simulator(&printer).state().trouble = None;
    wait_until_it_says(&mut window, "Not printing");
    click_there(&mut window, "Rename");
    type_into(&mut window, "Name", "Garage");
    let rename = window.get_all_by_role_and_label(Role::Button, "Rename");
    rename.last().unwrap().click();
    window.run_steps(4);
    wait_until_it_says(&mut window, "Garage");
    click_there(&mut window, "Take away…");
    window.get_by_label("Take Garage away?");
    click(&mut window, "Take it away");
    wait_until_it_says(&mut window, "There's no printer yet.");
}
