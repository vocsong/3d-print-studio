//! Having a model made for credits, the way a person would. Meshy is made up, and nothing goes over
//! the network.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::Queryable as _;
use image::{ImageFormat, RgbaImage};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use studio_app::{Engine, Reach};
use studio_core::MemorySecrets;
use studio_printer::link::Trouble;
use studio_providers::web::{Problem, Request, Web, Why};
use studio_reference::repository;

const KEY: &str = "msy-made-up-0123456789";

/// Makes a cube of everything, at once.
#[derive(Default)]
struct Meshy {
    ordered: Mutex<Vec<Value>>,
    /// What it says to the next orders instead.
    trouble: Mutex<Vec<Why>>,
}

fn picture() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let picture = RgbaImage::from_fn(96, 96, |x, y| {
        let near = (x as i32 - 48).pow(2) + (y as i32 - 48).pow(2) < 1600;
        image::Rgba(if near {
            [164, 237, 205, 255]
        } else {
            [40, 60, 70, 255]
        })
    });
    picture.write_to(&mut bytes, ImageFormat::Png).unwrap();
    bytes.into_inner()
}

impl Web for Meshy {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        let bytes = if request.url.ends_with(".glb") {
            fs::read(repository().join("rust/reference/inputs/cube.glb")).unwrap()
        } else if request.url.ends_with(".png") {
            picture()
        } else if let Some(body) = request.body {
            self.ordered.lock().unwrap().push(body.clone());
            if let Some(why) = self.trouble.lock().unwrap().pop() {
                return Err(why.into());
            }
            let number = self.ordered.lock().unwrap().len();
            json!({"id": format!("task-{number}")})
                .to_string()
                .into_bytes()
        } else if request.url.contains("tasks?") {
            br#"{"data": []}"#.to_vec()
        } else {
            let task = request.url.rsplit('/').next().unwrap();
            let answer = json!({
                "id": task, "status": "SUCCEEDED", "progress": 100, "consumed_credits": 5,
                "output": {
                    "model_urls": {"glb": format!("https://assets.meshy.ai/{task}.glb")},
                    "thumbnail_url": format!("https://assets.meshy.ai/{task}.png"),
                },
            });
            answer.to_string().into_bytes()
        };
        into.write_all(&bytes).unwrap();
        Ok(None)
    }
}

fn open_there(folder: &Path) -> (Window, Picked, Arc<Meshy>) {
    let meshy = Arc::new(Meshy::default());
    let web = meshy.clone();
    let (mut window, picked) = open_with(folder, move |store, worker, wake| {
        let nowhere = std::env::temp_dir().join("no slicer here");
        let reach = Reach {
            connect: Box::new(|_, _| panic!("there's no printer")),
            web,
            secrets: Arc::new(MemorySecrets::default()),
            look_at: Arc::new(|_| Err(Trouble::Unreachable)),
            clock: Arc::new(|| {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                now.unwrap().as_secs_f64()
            }),
        };
        let engine = Engine::start(store, worker, Some(nowhere), wake)?.with_reach(reach)?;
        Ok(engine.with_slicer(studio_slicer::made_up_engine()))
    });
    window.run_steps(3);
    (window, picked, meshy)
}

fn turn_on(window: &mut Window) {
    click(window, "Find a model");
    click(window, "Have one made");
    assert!(says(window, "Meshy is off."));
    click(window, "Turn it on under Settings");
    window
        .get_by_role_and_label(Role::PasswordInput, "Key for Meshy")
        .scroll_to_me();
    window.run_steps(8);
    type_into(window, "Key for Meshy", KEY);
    click_there(window, "Save the key and turn Meshy on");
    window.get_by_label("The most it may cost, in credits. Leave a box empty for no limit.");
    window
        .get_by_role_and_label(Role::TextInput, "In one day")
        .scroll_to_me();
    window.run_steps(8);
    type_into(window, "In one day", "ten");
    assert!(says(window, "Use whole numbers up to 1,000,000."));
    type_into(window, "In one day", "12");
    click_there(window, "Save the limits");
    shot(window, "settings-meshy");
    click(window, "Find a model");
    click(window, "Have one made");
}

/// Types into the box for a wish.
fn wish(window: &mut Window, label: &str, text: &str) {
    let role = Role::MultilineTextInput;
    window.get_by_role_and_label(role, label).focus();
    window.run_steps(2);
    window.get_by_role_and_label(role, label).type_text(text);
    window.run_steps(3);
}

#[test]
fn a_wish_becomes_a_part_of_the_right_size() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, _, meshy) = open_there(folder.path());
    turn_on(&mut window);
    // It says what it costs before there's anything to order.
    assert!(says(&window, "This costs 20 credits."));
    assert!(!can_click(&window, "Order it for 20 credits…"));
    window
        .get_by_role_and_label(Role::ComboBox, "Made by")
        .click();
    window.run_steps(4);
    click(&mut window, "Meshy 6 Lite, the cheapest");
    click(&mut window, "With colours");
    assert!(says(&window, "This costs 15 credits."));
    click(&mut window, "With colours");
    wish(&mut window, "What should it be?", "A small owl / 2");
    shot(&mut window, "made-form");
    click(&mut window, "Order it for 5 credits…");
    assert!(says(&window, "Your words go to Meshy."));
    shot(&mut window, "made-question");
    click(&mut window, "Not now");
    assert!(meshy.ordered.lock().unwrap().is_empty());
    click(&mut window, "Order it for 5 credits…");
    click(&mut window, "Order it for 5 credits");
    wait_for(&mut window, "Import it: A small owl / 2");
    assert_eq!(meshy.ordered.lock().unwrap().len(), 1);
    assert_eq!(
        meshy.ordered.lock().unwrap()[0]["prompt"],
        "A small owl / 2"
    );
    assert!(says(&window, "5 credits today, 5 this month"));
    // Its picture takes a moment.
    for _ in 0..20 {
        window.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    shot(&mut window, "made-ready");

    // The limit for a day holds.
    wish(&mut window, "What should it be?", "Another owl");
    click(&mut window, "Order it for 5 credits…");
    click(&mut window, "Order it for 5 credits");
    wait_for(&mut window, "Import it: Another owl");
    wish(&mut window, "What should it be?", "One more");
    click(&mut window, "Order it for 5 credits…");
    click(&mut window, "Order it for 5 credits");
    assert!(says(&window, "That's more than your limit for one day."));
    assert_eq!(meshy.ordered.lock().unwrap().len(), 2);

    click(&mut window, "Import it: A small owl / 2");
    wait_for(&mut window, "A small owl 2.glb is in your library.");
    click(&mut window, "Open it");
    wait_until(&mut window, |window| !says(window, "Reading the shapes"));
    open_slicing(&mut window);
    assert!(says(&window, "generated, and nobody has said how large"));
    click(&mut window, "Close");
    let part = saved(folder.path()).1.objects[0].name.clone();
    press(&mut window, &part);
    let height = window.get_by_role_and_label(Role::SpinButton, "How high it should be");
    height.scroll_to_me();
    window.run_steps(8);
    assert!(says(
        &window,
        "This was generated, so its size doesn't mean anything yet."
    ));
    shot(&mut window, "made-size");
    set_number(&mut window, "How high it should be", "60");
    click_there(&mut window, "Use this size");
    wait_until(&mut window, |window| {
        !says(window, "doesn't mean anything yet")
    });
    let (_, scene) = saved(folder.path());
    let bounds = scene.objects[0].bounds;
    assert!(
        (bounds.max[2] - 60.0).abs() < 1e-6 && bounds.min[2].abs() < 1e-6,
        "{bounds:?}"
    );
    assert!(
        (bounds.min[0] + bounds.max[0] - 256.0).abs() < 1e-6,
        "{bounds:?}"
    );
    assert!(!scene.objects[0].size_unknown);
    let origin = scene.imports[0].origin.as_ref().unwrap();
    assert_eq!(
        (&origin.site[..], origin.title.as_deref()),
        ("Meshy", Some("A small owl / 2"))
    );
    open_slicing(&mut window);
    assert!(!says(&window, "nobody has said how large"));
}

#[test]
fn an_order_that_got_lost_is_not_repeated() {
    let folder = tempfile::tempdir().unwrap();
    let (mut window, picked, meshy) = open_there(folder.path());
    turn_on(&mut window);
    click(&mut window, "From a picture");
    let file = folder.path().join("my owl.png");
    fs::write(&file, b"no picture").unwrap();
    *picked.lock().unwrap() = Some(file.clone());
    click(&mut window, "Choose a picture…");
    assert!(says(&window, "Meshy can't use that."));
    fs::write(&file, picture()).unwrap();
    *picked.lock().unwrap() = Some(file);
    click(&mut window, "Choose a picture…");
    assert!(!says(&window, "Meshy can't use that."));
    window
        .get_by_role_and_label(Role::ComboBox, "Made by")
        .click();
    window.run_steps(4);
    click(&mut window, "Meshy 6 Lite, the cheapest");
    meshy.trouble.lock().unwrap().push(Why::Late);
    click(&mut window, "Order it for 5 credits…");
    assert!(says(&window, "The picture my owl.png goes to Meshy."));
    click(&mut window, "Order it for 5 credits");
    wait_until_it_says(&mut window, "Did it arrive?");
    assert!(says(&window, "Studio won't send it again."));
    shot(&mut window, "made-unclear");
    click(&mut window, "Look in my account: my owl.png");
    wait_until_it_says(&mut window, "probably never arrived");
    click(&mut window, "It wasn't made: my owl.png");
    wait_until_it_says(&mut window, "You said that it wasn't made.");
    assert!(!says(&window, "this month"));
    let ordered = meshy.ordered.lock().unwrap();
    assert_eq!(ordered.len(), 1);
    let link = ordered[0]["image_url"].as_str().unwrap();
    assert!(link.starts_with("data:image/png;base64,") && !link.contains("owl"));
}
