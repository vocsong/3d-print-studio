//! Slicing a plate: the settings, what's in the way, and what came out.

use super::{Loaded, find_plate, plate_name};
use crate::{
    engine::{Engine, RECENT_JOBS},
    text::{duration, plain},
    theme::{self, main_button},
};
use eframe::egui::{Button, Grid, RichText, Ui};
use std::time::Duration;
use studio_core::{AssetId, Error, Job, JobId, JobState, ProjectId};
use studio_inspect::Settings;
use studio_scene::{Plate, Scene};
use studio_slicer::{
    Brim, Engine as Slicer, Profile, SLICE, Slice, SliceRequest, left_out, material, obstacles,
    readable, slice_request, slice_result,
};

/// The card for one plate.
pub struct Slicing {
    pub plate: String,
    /// A profile's id. Until the user picks one, it's the one for the plate's filament.
    chosen: Option<String>,
    /// The version and the settings for which the user agreed that something is left out.
    accepted: Option<(i64, String)>,
    all_settings: bool,
    /// Of this plate, the newest first. Read again when something changes.
    past: Vec<Past>,
    changes: u64,
    problem: Option<String>,
    /// The job that's running, and when it was first seen.
    since: Option<(JobId, f64)>,
}

struct Past {
    job: Job,
    request: SliceRequest,
    slice: Option<Slice<i64>>,
    /// The plate is still the same as when it was sliced.
    current: bool,
}

pub enum Wish {
    Close,
    /// To look the plate over, for lines like these.
    Check(Settings),
    /// The sliced file, for the user to keep.
    Save(AssetId),
    /// To look at what that job made.
    Layers(JobId),
    Print(JobId),
    /// The user printed it without Studio.
    Printed(JobId),
}

/// The part of a scene that a slice depends on.
fn same_plate(old: &Scene<i64>, new: &Scene<i64>, id: &str) -> bool {
    let parts = |scene: &Scene<i64>| {
        let plate = scene.plates.iter().find(|plate| plate.id == id)?;
        let parts = studio_slicer::parts(scene, plate).into_iter().map(|part| {
            let filament = scene.filaments.iter().find(|f| Some(f.id) == part.filament);
            let material = filament.map(|filament| filament.material.clone());
            (part.mesh, part.transform, material, part.painted() > 0)
        });
        Some(parts.collect::<Vec<_>>())
    };
    let (old, new) = (parts(old), parts(new));
    old.is_some() && old == new
}

fn load(
    engine: &Engine,
    project: ProjectId,
    plate: &str,
    scene: &Scene<i64>,
) -> Result<Vec<Past>, Error> {
    let mut past = Vec::new();
    for job in engine.store.recent_jobs(RECENT_JOBS)? {
        if job.kind != SLICE {
            continue;
        }
        let request = slice_request(&job)?;
        if request.project != project.0 || request.plate != plate {
            continue;
        }
        let done = job.state == JobState::Completed;
        let then = engine.store.revision(project, request.revision)?.scene;
        let then: Scene<i64> = serde_json::from_value(then)?;
        past.push(Past {
            slice: done.then(|| slice_result(&job)).transpose()?,
            current: same_plate(&then, scene, plate),
            job,
            request,
        });
        // The one before it is only of interest if this one didn't work.
        if done || past.len() == 3 {
            break;
        }
    }
    Ok(past)
}

impl Slicing {
    pub fn new(plate: &str) -> Self {
        Self {
            plate: plate.to_owned(),
            chosen: None,
            accepted: None,
            all_settings: false,
            past: Vec::new(),
            changes: 0,
            problem: None,
            since: None,
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        loaded: &Loaded,
        busy: bool,
    ) -> Option<Wish> {
        let scene = &loaded.scene;
        let changes = engine.changes();
        if self.changes != changes {
            self.changes = changes;
            match load(engine, loaded.project.id, &self.plate, scene) {
                Ok(past) => (self.past, self.problem) = (past, None),
                Err(error) => self.problem = Some(error.to_string()),
            }
        }
        let mut wish = None;
        theme::panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let position = scene.plates.iter().position(|plate| plate.id == self.plate);
            let plate = position.map(|position| plate_name(&scene.plates[position], position));
            ui.strong(format!("Slice {}", plate.unwrap_or_default()));
            match engine.slicer() {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for Bambu Studio…");
                    });
                }
                Some(Err(problem)) => {
                    ui.colored_label(theme::WARNING, problem);
                    if ui.button("Look again").clicked() {
                        engine.look_for_slicer_again();
                    }
                }
                Some(Ok(slicer)) => {
                    wish = self.show_settings(ui, engine, loaded, &slicer, busy);
                }
            }
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::ERROR, problem);
            }
            wish = self.show_past(ui, engine).or(wish.take());
            if ui.button("Close").clicked() {
                wish = Some(Wish::Close);
            }
        });
        wish
    }

    /// The settings, and everything about whether this plate can be sliced with them.
    fn show_settings(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        loaded: &Loaded,
        slicer: &Slicer,
        busy: bool,
    ) -> Option<Wish> {
        let scene = &loaded.scene;
        let plate = find_plate(scene, &self.plate);
        let fitting = material(scene, plate);
        let fitting = slicer
            .profiles
            .iter()
            .find(|p| Some(&p.material[..]) == fitting);
        let chosen = self.chosen.as_ref().and_then(|id| slicer.profile(id));
        let mut profile = chosen.or(fitting).or(slicer.profiles.first())?;
        for other in &slicer.profiles {
            let name = format!("{}, {} mm layers", other.material, plain(other.layer));
            if ui.radio(other.id == profile.id, name).clicked() {
                self.chosen = Some(other.id.clone());
                profile = other;
            }
        }
        show_facts(ui, slicer, profile, self.all_settings);
        let text = if self.all_settings {
            "Fewer settings"
        } else {
            "All settings"
        };
        if ui.button(text).clicked() {
            self.all_settings = !self.all_settings;
        }

        let in_the_way = obstacles(scene, plate, profile);
        for obstacle in &in_the_way {
            ui.colored_label(theme::WARNING, obstacle);
        }
        let now = loaded.project.current_revision;
        let left_out = left_out(scene, plate, profile);
        let mut accepted = self.accepted == Some((now, profile.hash.clone()));
        if in_the_way.is_empty() && !left_out.is_empty() {
            for text in &left_out {
                ui.label(text);
            }
            if ui.checkbox(&mut accepted, "That's fine").changed() {
                self.accepted = accepted.then(|| (now, profile.hash.clone()));
            }
        }
        let running = self.past.iter().any(|past| past.is_going_on());
        let ready = in_the_way.is_empty() && (accepted || left_out.is_empty()) && !running && !busy;
        let mut wish = None;
        ui.horizontal(|ui| {
            let button = ui.add_enabled_ui(ready, |ui| main_button(ui, "Slice now"));
            if button.inner.clicked() {
                let request = self.request(loaded, plate, profile, accepted);
                self.problem = engine.slice(&request).err().map(|error| error.to_string());
            }
            if ui.button("Check it first").clicked() {
                let settings = Settings::default();
                wish = Some(Wish::Check(Settings {
                    first_layer: profile.facts.first_layer.unwrap_or(settings.first_layer),
                    line: profile.facts.line.unwrap_or(settings.line),
                    ..settings
                }));
            }
        });
        wish
    }

    fn request(
        &self,
        loaded: &Loaded,
        plate: &Plate,
        profile: &Profile,
        accepted: bool,
    ) -> SliceRequest {
        let plates = &loaded.scene.plates;
        let position = plates.iter().position(|other| other.id == plate.id);
        let name = plate_name(plate, position.unwrap_or(0));
        SliceRequest {
            project: loaded.project.id.0,
            revision: loaded.project.current_revision,
            plate: plate.id.clone(),
            profile: profile.id.clone(),
            hash: profile.hash.clone(),
            accepted,
            name: format!("{} of {}", name, loaded.project.title),
        }
    }

    /// What's going on, and how it ended last time.
    fn show_past(&mut self, ui: &mut Ui, engine: &Engine) -> Option<Wish> {
        let mut wish = None;
        for past in &self.past {
            ui.separator();
            let job = &past.job;
            match (&past.slice, job.state) {
                (Some(slice), _) => {
                    let summary = &slice.summary;
                    ui.label(RichText::new(duration(summary.seconds)).heading());
                    let (grams, metres) = (summary.grams, summary.metres);
                    ui.label(format!(
                        "{grams:.1} g of {}, {metres:.1} m, in {} layers",
                        slice.profile.material, summary.layers
                    ));
                    if !past.current {
                        let text = "The plate changed since this was sliced.";
                        ui.colored_label(theme::WARNING, text);
                    }
                    let version = readable(&slice.version);
                    ui.weak(format!("Estimated by Bambu Studio {version}."));
                    ui.horizontal(|ui| {
                        if ui.button("See the layers").clicked() {
                            wish = Some(Wish::Layers(job.id));
                        }
                        // What isn't on the plate any more shouldn't be printed by mistake.
                        if past.current && main_button(ui, "Print it").clicked() {
                            wish = Some(Wish::Print(job.id));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Save the sliced file").clicked() {
                            wish = Some(Wish::Save(AssetId(slice.file)));
                        }
                        let about =
                            "To keep account of the filament when you print it without Studio";
                        if ui.button("I printed it…").on_hover_text(about).clicked() {
                            wish = Some(Wish::Printed(job.id));
                        }
                    });
                }
                (None, JobState::Queued) => {
                    ui.label("Waiting for another plate to finish.");
                    cancel(ui, engine, job);
                }
                (None, JobState::Running) => {
                    let now = ui.input(|input| input.time);
                    let since = self.since.filter(|(id, _)| *id == job.id);
                    let (_, since) = *self.since.insert(since.unwrap_or((job.id, now)));
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Slicing… {:.0} s", now - since));
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                    cancel(ui, engine, job);
                }
                (None, JobState::Cancelled) => drop(ui.weak("The last time it was cancelled.")),
                (None, JobState::Failed | JobState::Completed) => {
                    let reason = job.error.as_deref().unwrap_or("It didn't work.");
                    ui.colored_label(theme::ERROR, reason);
                }
            }
        }
        wish
    }

    /// What to call the sliced file.
    pub fn file_name(&self, loaded: &Loaded) -> String {
        let past = self.past.iter().find(|past| past.slice.is_some());
        past.map_or_else(
            || loaded.project.title.clone(),
            |past| past.request.name.clone(),
        )
    }
}

impl Past {
    fn is_going_on(&self) -> bool {
        matches!(self.job.state, JobState::Queued | JobState::Running)
    }
}

fn cancel(ui: &mut Ui, engine: &Engine, job: &Job) {
    if job.cancel_requested {
        ui.weak("Cancelling…");
    } else if ui.add(Button::new("Cancel")).clicked() {
        engine.cancel(job.id);
    }
}

fn show_facts(ui: &mut Ui, slicer: &Slicer, profile: &Profile, all: bool) {
    let facts = &profile.facts;
    let unknown = || "Unknown".to_owned();
    let number = |number: Option<f64>, unit: &str| {
        number.map_or_else(unknown, |number| format!("{}{unit}", plain(number)))
    };
    let range = |range: Option<[f64; 2]>, unit: &str| match range {
        None => unknown(),
        Some([least, most]) if least == most => format!("{} {unit}", plain(least)),
        Some([least, most]) => format!("{}–{} {unit}", plain(least), plain(most)),
    };
    let first_and_later = |[first, later]: [Option<f64>; 2]| match (first, later) {
        (Some(first), Some(later)) if first != later => {
            format!("{} °C, first layer {} °C", plain(later), plain(first))
        }
        (_, later) => number(later, " °C"),
    };
    let grid = Grid::new("slicing facts")
        .num_columns(2)
        .spacing([14.0, 2.0]);
    grid.min_row_height(18.0).show(ui, |ui| {
        let mut fact = |name: &str, value: String| {
            ui.weak(name);
            ui.label(value);
            ui.end_row();
        };
        fact("Printer", profile.machine.clone());
        fact("Nozzle", format!("{} mm", plain(profile.nozzle)));
        fact("Plate", profile.bed.clone());
        fact("First layer", number(facts.first_layer, " mm"));
        let walls = facts.walls.map_or_else(unknown, |walls| walls.to_string());
        fact("Walls", walls);
        let pattern = facts.infill_pattern.as_deref();
        let pattern = pattern.map(|pattern| format!(", {pattern}"));
        fact(
            "Infill",
            number(facts.infill, "%") + &pattern.unwrap_or_default(),
        );
        fact(
            "Supports",
            match facts.supports {
                Some(true) => "On".to_owned(),
                Some(false) => "Off".to_owned(),
                None => unknown(),
            },
        );
        if !all {
            return;
        }
        fact(
            "Brim",
            match facts.brim {
                Some(Brim::Auto) => "The slicer decides".to_owned(),
                Some(Brim::None) => "None".to_owned(),
                None => "Not in the preset".to_owned(),
            },
        );
        fact("Outer line", number(facts.line, " mm wide"));
        fact("Nozzle heat", first_and_later(facts.nozzle));
        fact("Bed heat", first_and_later(facts.bed));
        fact("First layer speed", range(facts.first_layer_speed, "mm/s"));
        fact("Outer wall speed", range(facts.outer_wall_speed, "mm/s"));
        fact("Flow limit", range(facts.flow_limit, "mm³/s"));
        fact("Flow", number(facts.flow_ratio, ""));
        fact("Preset", profile.presets.process.clone());
        fact("Filament preset", profile.presets.filament.clone());
        fact(
            "Slicer",
            format!("Bambu Studio {}", readable(&slicer.version)),
        );
    });
}
