//! Models on the web that the user wants to find again.

use crate::{
    notes::{Notes, words},
    page::Page,
};
use serde::{Deserialize, Serialize};
use studio_core::{Changes, Error, Record, RecordId, Store};

const BOOKMARK: &str = "bookmark";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bookmark {
    pub page: Page,
    pub notes: Notes,
}

/// The last changed ones come first.
pub fn bookmarks(store: &Store) -> Result<Vec<Record<Bookmark>>, Error> {
    let mut all: Vec<Record<Bookmark>> = store.records(BOOKMARK, None)?;
    all.sort_by(|a, b| (&b.updated_at, b.id).cmp(&(&a.updated_at, a.id)));
    Ok(all)
}

/// Keeps a page. If it's kept already, that one stays as it is.
pub fn add_bookmark(changes: &Changes<'_>, page: &Page, notes: &Notes) -> Result<RecordId, Error> {
    let all: Vec<Record<Bookmark>> = changes.records(BOOKMARK, None)?;
    if let Some(known) = all.iter().find(|known| known.body.page.is_same(page)) {
        return Ok(known.id);
    }
    let (page, notes) = (page.clone(), notes.cleaned());
    changes.add_record(BOOKMARK, None, &Bookmark { page, notes })
}

pub fn set_bookmark(changes: &Changes<'_>, id: RecordId, notes: &Notes) -> Result<(), Error> {
    let known: Record<Bookmark> = changes.record(BOOKMARK, id)?;
    let new = Bookmark {
        notes: notes.cleaned(),
        ..known.body.clone()
    };
    if new == known.body {
        return Ok(());
    }
    changes.set_record(BOOKMARK, id, &new)
}

/// What was imported from there stays, with its own notes.
pub fn delete_bookmark(changes: &Changes<'_>, id: RecordId) -> Result<(), Error> {
    changes.delete_record(BOOKMARK, id)
}

impl Bookmark {
    /// Whether all of these words are in it. Large and small letters are the same.
    pub fn has(&self, wanted: &str) -> bool {
        let Notes {
            title,
            creator,
            licence,
            ..
        } = &self.notes;
        let text = |part: &Option<String>| part.clone().unwrap_or_default();
        let all = [
            text(title),
            text(creator),
            text(licence),
            self.page.url().to_owned(),
        ];
        let (all, wanted) = (all.join(" ").to_lowercase(), wanted.to_lowercase());
        let mut wanted = words(&wanted).peekable();
        wanted.peek().is_some() && wanted.all(|word| all.contains(word))
    }
}
