//! Files that come from outside: opened with Studio by a double-click, or dropped on its window.

use crate::theme::{self, ACCENT, BASE};
use eframe::egui::{Align2, Area, Context, Id, LayerId, Order, RichText, vec2};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};
use studio_import::Place;
use studio_ops::{BACKUP_ENDING, PROJECT_ENDING};

/// What was opened with Studio. That can happen at any time, from any thread, and before there's a
/// library to put it in.

#[derive(Clone, Default)]
pub struct Inbox(Arc<Inside>);

#[derive(Default)]
struct Inside {
    /// `None` if nobody asked for anything.
    files: Mutex<Option<Vec<PathBuf>>>,
    /// Known once there's a window.
    context: OnceLock<Context>,
}

impl Inbox {
    /// Without any files, the user only wants to see Studio.
    pub fn add(&self, new: impl IntoIterator<Item = PathBuf>) {
        let mut files = self.0.files.lock().unwrap_or_else(PoisonError::into_inner);
        files.get_or_insert_with(Vec::new).extend(new);
        drop(files);
        if let Some(context) = self.0.context.get() {
            context.request_repaint();
        }
    }

    /// The window that wants to know when something comes.
    pub(crate) fn wake(&self, context: &Context) {
        let _ = self.0.context.set(context.clone());
    }

    pub(crate) fn take(&self) -> Option<Vec<PathBuf>> {
        let mut files = self.0.files.lock().unwrap_or_else(PoisonError::into_inner);
        files.take()
    }
}

/// Where files go that are dropped on the window.
pub enum Target {
    Library,
    /// A plate of the open project, and what it's called.
    Plate(Place, String),
    /// The user is in the middle of something else.
    Nowhere,
}

fn ends_with(file: &Path, ending: &str) -> bool {
    let found = file.extension();
    found.is_some_and(|found| found.eq_ignore_ascii_case(ending))
}

pub fn is_backup(file: &Path) -> bool {
    ends_with(file, BACKUP_ENDING)
}

/// The files that were just dropped on the window.
pub fn dropped(context: &Context) -> Vec<PathBuf> {
    context.input(|input| {
        let files = input.raw.dropped_files.iter();
        files.map(|file| file.path().to_owned()).collect()
    })
}

/// Says over everything else what dropping would do, while files are dragged over the window.
pub fn show_target(context: &Context, target: &Target) {
    let files: Vec<_> = context.input(|input| {
        let files = input.raw.hovered_files.iter();
        files.map(|file| file.path.clone()).collect()
    });
    if files.is_empty() {
        return;
    }
    let it = if files.len() == 1 { "it" } else { "them" };
    let own = |file: &Option<PathBuf>| {
        file.as_ref()
            .is_some_and(|file| is_backup(file) || ends_with(file, PROJECT_ENDING))
    };
    let text = match target {
        _ if files.iter().all(own) => format!("Drop {it} here to open {it}"),
        Target::Library => format!("Drop {it} here to add {it} to your library"),
        Target::Plate(_, name) => format!("Drop {it} here to add {it} to {name}"),
        Target::Nowhere => format!("Finish what's open first, then drop {it} here"),
    };
    let id = Id::unique("dragged files");
    let over = LayerId::new(Order::Foreground, id.with("shade"));
    let whole = context.content_rect();
    let painter = context.layer_painter(over);
    painter.rect_filled(whole, 0.0, BASE.gamma_multiply(0.8));
    let area = Area::new(id).order(Order::Tooltip).interactable(false);
    area.anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(context, |ui| {
            theme::dialog().show(ui, |ui| {
                ui.label(RichText::new(text).size(20.0).color(ACCENT));
            });
        });
}
