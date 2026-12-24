//! Finding projects, and what they're filed under.

use crate::{
    Changes, Error, Project, ProjectId, Store,
    projects::{COLUMNS, find_project, read_project},
    read_json,
};
use std::collections::BTreeSet;

/// These count characters, not bytes.
pub const MAX_TITLE: usize = 120;
pub const MAX_COLLECTION: usize = 120;
pub const MAX_TAG: usize = 40;
pub const MAX_TAGS: usize = 32;

/// What a project is called and filed under.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Details {
    pub title: String,
    pub collection: Option<String>,
    pub tags: Vec<String>,
}

/// Which projects to show. Empty parts match everything.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    /// Part of the title, collection or tags, in any case.
    pub text: String,
    /// The whole collection name.
    pub collection: Option<String>,
    /// A whole tag.
    pub tag: Option<String>,
}

/// Some of the projects that match, most recently changed first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shelf {
    pub projects: Vec<Project>,
    /// Older ones match too.
    pub more: bool,
}

/// Every collection and tag in use, in alphabetical order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Labels {
    pub collections: Vec<String>,
    pub tags: Vec<String>,
}

fn clean(text: &str, limit: usize, too_long: &'static str) -> Result<String, Error> {
    let text = text.trim();
    if text.chars().count() > limit {
        return Err(Error::Invalid(too_long));
    }
    if text.chars().any(char::is_control) {
        return Err(Error::Invalid("Names can't contain line breaks or tabs."));
    }
    Ok(text.to_owned())
}

pub(crate) fn clean_title(title: &str) -> Result<String, Error> {
    let title = clean(title, MAX_TITLE, "Names can be up to 120 characters.")?;
    if title.is_empty() {
        return Err(Error::Invalid("Give the project a name."));
    }
    Ok(title)
}

impl Details {
    fn cleaned(&self) -> Result<Self, Error> {
        let collection = self.collection.as_deref().unwrap_or_default();
        let collection = clean(
            collection,
            MAX_COLLECTION,
            "Collection names can be up to 120 characters.",
        )?;
        let mut tags = BTreeSet::new();
        for tag in &self.tags {
            let tag = clean(tag, MAX_TAG, "Tags can be up to 40 characters.")?;
            if !tag.is_empty() {
                tags.insert(tag);
            }
        }
        if tags.len() > MAX_TAGS {
            return Err(Error::Invalid("A project can have up to 32 tags."));
        }
        Ok(Self {
            title: clean_title(&self.title)?,
            collection: Some(collection).filter(|name| !name.is_empty()),
            tags: tags.into_iter().collect(),
        })
    }
}

/// The same for texts that differ only in case. Going through capitals makes `ß` match `SS` and
/// both small sigmas match each other. Starting from small letters does the same for `ẞ`.
fn fold(text: &str) -> String {
    let small = text.chars().flat_map(char::to_lowercase);
    let capitals = small.flat_map(char::to_uppercase);
    capitals.flat_map(char::to_lowercase).collect()
}

impl Filter {
    /// `text` is this filter's text after [`fold`].
    fn matches(&self, project: &Project, text: &str) -> bool {
        let filed = |wanted: &Option<String>| wanted.is_none() || *wanted == project.collection;
        if !filed(&self.collection)
            || self
                .tag
                .as_ref()
                .is_some_and(|tag| !project.tags.contains(tag))
        {
            return false;
        }
        text.is_empty()
            || std::iter::once(&project.title)
                .chain(&project.collection)
                .chain(&project.tags)
                .any(|field| fold(field).contains(text))
    }
}

impl Store {
    /// The first `limit` projects that match.
    pub fn library(&self, filter: &Filter, limit: usize) -> Result<Shelf, Error> {
        let text = fold(filter.text.trim());
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM projects WHERE binned_at IS NULL
             ORDER BY updated_at DESC, id DESC"
        ))?;
        let mut shelf = Shelf::default();
        for project in query.query_map([], read_project)? {
            let project = project?;
            if !filter.matches(&project, &text) {
                continue;
            }
            if shelf.projects.len() == limit {
                shelf.more = true;
                break;
            }
            shelf.projects.push(project);
        }
        Ok(shelf)
    }

    pub fn labels(&self) -> Result<Labels, Error> {
        let db = self.db()?;
        let mut query =
            db.prepare("SELECT collection, tags FROM projects WHERE binned_at IS NULL")?;
        let rows = query.query_map([], |row| {
            let tags: Vec<String> = read_json(1, &row.get::<_, String>(1)?)?;
            Ok((row.get::<_, Option<String>>(0)?, tags))
        })?;
        let (mut collections, mut tags) = (BTreeSet::new(), BTreeSet::new());
        for row in rows {
            let (collection, more) = row?;
            collections.extend(collection);
            tags.extend(more);
        }
        Ok(Labels {
            collections: collections.into_iter().collect(),
            tags: tags.into_iter().collect(),
        })
    }
}

impl Changes<'_> {
    /// Renames or refiles a project, but only if `expected` is still its details version.
    /// Returns how it was saved.
    pub fn set_details(
        &self,
        id: ProjectId,
        expected: i64,
        details: &Details,
    ) -> Result<Project, Error> {
        let details = details.cleaned()?;
        let current = find_project(&self.tx, id)?.details_version;
        if current != expected {
            return Err(Error::Stale { expected, current });
        }
        self.tx.execute(
            "UPDATE projects SET title = ?2, collection = ?3, tags = ?4,
                 details_version = details_version + 1,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
            (
                id.0,
                details.title,
                details.collection,
                serde_json::to_string(&details.tags)?,
            ),
        )?;
        find_project(&self.tx, id)
    }
}
