//! Projects are a chain of revisions. Every change, including undo, adds one.

use crate::{
    Changes, Error, ProjectId, Store,
    library::{Details, clean_title},
    read_json,
};
use rusqlite::{Connection, OptionalExtension as _, Row};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub title: String,
    pub current_revision: i64,
    pub collection: Option<String>,
    /// In alphabetical order.
    pub tags: Vec<String>,
    /// Goes up each time the title, collection or tags change.
    pub details_version: i64,
    /// Such as `2026-12-23T08:15:30.123Z`.
    pub updated_at: String,
    /// When it was put in the bin, if it's there. Then it isn't in the library.
    pub binned_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Revision {
    pub number: i64,
    pub parent: Option<i64>,
    pub scene: Value,
    pub operation: Value,
}

pub(crate) const COLUMNS: &str =
    "id, title, current_revision, collection, tags, details_version, updated_at, binned_at";

pub(crate) fn read_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId(row.get(0)?),
        title: row.get(1)?,
        current_revision: row.get(2)?,
        collection: row.get(3)?,
        tags: read_json(4, &row.get::<_, String>(4)?)?,
        details_version: row.get(5)?,
        updated_at: row.get(6)?,
        binned_at: row.get(7)?,
    })
}

fn find_past(db: &Connection, id: ProjectId) -> Result<Vec<Past>, Error> {
    let mut query = db.prepare(
        "SELECT scene, operation, created_at FROM revisions WHERE project_id = ?1 ORDER BY number",
    )?;
    let past = query.query_map([id.0], |row| {
        Ok(Past {
            scene: read_json(0, &row.get::<_, String>(0)?)?,
            operation: read_json(1, &row.get::<_, String>(1)?)?,
            created_at: row.get(2)?,
        })
    })?;
    Ok(past.collect::<Result<_, _>>()?)
}

pub(crate) fn find_project(db: &Connection, id: ProjectId) -> Result<Project, Error> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM projects WHERE id = ?1"),
        [id.0],
        read_project,
    )
    .optional()?
    .ok_or(Error::NotFound("project"))
}

/// What a project looks like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPicture {
    /// The version that it shows.
    pub revision: i64,
    /// A small PNG, or `None` if there's nothing to see.
    pub file: Option<Vec<u8>>,
}

/// A revision without its scene, for a list.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub number: i64,
    /// What made it.
    pub operation: Value,
    /// Such as `2026-12-23T08:15:30.123Z`.
    pub created_at: String,
}

/// A version with everything in it, to take it to another library.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub scene: Value,
    pub operation: Value,
    /// When, as in [`Version::created_at`]. If it isn't a time, the version counts as new.
    pub created_at: String,
}

/// Whether this is a time as the database writes it.
fn is_time(text: &str) -> bool {
    const FORM: &[u8] = b"0000-00-00T00:00:00.000Z";
    let fits = |(have, want): (u8, &u8)| match want {
        b'0' => have.is_ascii_digit(),
        other => have == *other,
    };
    text.len() == FORM.len() && text.bytes().zip(FORM).all(fits)
}

/// Whether undo and redo lead to versions that are there already. `number` is this version's own.
fn leads_back(operation: &Value, number: i64, undos: &BTreeSet<i64>) -> bool {
    let earlier = |name: &str| {
        let to = operation[name].as_i64();
        to.is_some_and(|to| (1..number).contains(&to))
    };
    match operation["operation"].as_str() {
        Some(UNDO) => earlier("revision") && earlier("undid"),
        Some(REDO) => {
            let next = &operation["next"];
            let known = next.as_i64().is_some_and(|next| undos.contains(&next));
            earlier("revision") && (next.is_null() || known)
        }
        _ => true,
    }
}

/// Which revisions undo and redo would go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Steps {
    pub undo: Option<i64>,
    pub redo: Option<i64>,
}

const UNDO: &str = "undo";
const REDO: &str = "redo";
const RESTORE: &str = "restore";

/// The revision that first had this one's scene, and what came before that. An undo or a redo
/// repeats an earlier scene, and says which revision it came from.
fn first_with_scene(
    db: &Connection,
    id: ProjectId,
    number: i64,
) -> Result<(i64, Option<i64>), Error> {
    let (parent, operation) = find_operation(db, id, number)?;
    let repeats = matches!(operation["operation"].as_str(), Some(UNDO | REDO));
    match operation["revision"].as_i64() {
        Some(first) if repeats => Ok((first, find_operation(db, id, first)?.0)),
        _ => Ok((number, parent)),
    }
}

/// The undo that redo would cancel. After an undo, that's the undo itself. A redo says which one
/// is next, so finding it never takes a walk through the history.
fn next_to_cancel(db: &Connection, id: ProjectId, number: i64) -> Result<Option<i64>, Error> {
    let (_, operation) = find_operation(db, id, number)?;
    Ok(match operation["operation"].as_str() {
        Some(UNDO) => Some(number),
        Some(REDO) => operation["next"].as_i64(),
        _ => None,
    })
}

/// The revision that this undo went back from.
fn undone_by(db: &Connection, id: ProjectId, undo: i64) -> Result<i64, Error> {
    let (_, operation) = find_operation(db, id, undo)?;
    operation["undid"]
        .as_i64()
        .ok_or(Error::NotFound("revision"))
}

fn find_steps(db: &Connection, id: ProjectId, current: i64) -> Result<Steps, Error> {
    let (_, undo) = first_with_scene(db, id, current)?;
    let redo = next_to_cancel(db, id, current)?;
    let redo = redo.map(|undo| undone_by(db, id, undo)).transpose()?;
    Ok(Steps { undo, redo })
}

fn find_operation(
    db: &Connection,
    id: ProjectId,
    number: i64,
) -> Result<(Option<i64>, Value), Error> {
    db.query_row(
        "SELECT parent, operation FROM revisions WHERE project_id = ?1 AND number = ?2",
        (id.0, number),
        |row| Ok((row.get(0)?, read_json(1, &row.get::<_, String>(1)?)?)),
    )
    .optional()?
    .ok_or(Error::NotFound("revision"))
}

fn find_revision(db: &Connection, id: ProjectId, number: i64) -> Result<Revision, Error> {
    let (parent, scene, operation) = db
        .query_row(
            "SELECT parent, scene, operation FROM revisions WHERE project_id = ?1 AND number = ?2",
            (id.0, number),
            |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::NotFound("revision"))?;
    Ok(Revision {
        number,
        parent,
        scene: serde_json::from_str(&scene)?,
        operation: serde_json::from_str(&operation)?,
    })
}

impl Store {
    pub fn project(&self, id: ProjectId) -> Result<Project, Error> {
        find_project(&*self.db()?, id)
    }

    /// All of them, also those in the bin. Most recently changed first.
    pub fn projects(&self) -> Result<Vec<Project>, Error> {
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM projects ORDER BY updated_at DESC, id DESC"
        ))?;
        let projects = query
            .query_map([], read_project)?
            .collect::<Result<_, _>>()?;
        Ok(projects)
    }

    pub fn revision(&self, id: ProjectId, number: i64) -> Result<Revision, Error> {
        find_revision(&*self.db()?, id, number)
    }

    /// The latest `limit` versions, newest first.
    pub fn versions(&self, id: ProjectId, limit: u32) -> Result<Vec<Version>, Error> {
        let db = self.db()?;
        let mut query = db.prepare(
            "SELECT number, operation, created_at FROM revisions WHERE project_id = ?1
             ORDER BY number DESC LIMIT ?2",
        )?;
        let versions = query.query_map((id.0, limit), |row| {
            Ok(Version {
                number: row.get(0)?,
                operation: read_json(1, &row.get::<_, String>(1)?)?,
                created_at: row.get(2)?,
            })
        })?;
        Ok(versions.collect::<Result<_, _>>()?)
    }

    /// What's in the bin. What was put there last comes first.
    pub fn bin(&self) -> Result<Vec<Project>, Error> {
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM projects WHERE binned_at IS NOT NULL
             ORDER BY binned_at DESC, id DESC"
        ))?;
        let projects = query.query_map([], read_project)?;
        Ok(projects.collect::<Result<_, _>>()?)
    }

    /// Everything that a project has been, oldest first.
    pub fn past(&self, id: ProjectId) -> Result<Vec<Past>, Error> {
        find_past(&*self.db()?, id)
    }

    /// What a project looked like when somebody made a picture of it last.
    pub fn picture(&self, id: ProjectId) -> Result<Option<ProjectPicture>, Error> {
        let query = "SELECT revision, picture FROM pictures WHERE project_id = ?1";
        let read = |row: &Row<'_>| {
            Ok(ProjectPicture {
                revision: row.get(0)?,
                file: row.get(1)?,
            })
        };
        Ok(self.db()?.query_row(query, [id.0], read).optional()?)
    }

    pub fn steps(&self, id: ProjectId) -> Result<Steps, Error> {
        let db = self.db()?;
        let current = find_project(&db, id)?.current_revision;
        find_steps(&db, id, current)
    }
}

impl Changes<'_> {
    pub fn project(&self, id: ProjectId) -> Result<Project, Error> {
        find_project(&self.tx, id)
    }

    pub fn revision(&self, id: ProjectId, number: i64) -> Result<Revision, Error> {
        find_revision(&self.tx, id, number)
    }

    /// See [`Store::past`].
    pub fn past(&self, id: ProjectId) -> Result<Vec<Past>, Error> {
        find_past(&self.tx, id)
    }

    /// Keeps a picture of a project, in place of an older one.
    pub fn save_picture(&self, id: ProjectId, picture: &ProjectPicture) -> Result<(), Error> {
        find_project(&self.tx, id)?;
        self.tx.execute(
            "INSERT INTO pictures (project_id, revision, picture) VALUES (?1, ?2, ?3)
             ON CONFLICT (project_id) DO UPDATE
             SET revision = excluded.revision, picture = excluded.picture",
            (id.0, picture.revision, &picture.file),
        )?;
        Ok(())
    }

    /// Takes a project out of the library. Everything about it stays the way it is.
    pub fn put_in_bin(&self, id: ProjectId) -> Result<(), Error> {
        find_project(&self.tx, id)?;
        self.tx.execute(
            "UPDATE projects SET binned_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1 AND binned_at IS NULL",
            [id.0],
        )?;
        Ok(())
    }

    pub fn take_out_of_bin(&self, id: ProjectId) -> Result<(), Error> {
        find_project(&self.tx, id)?;
        let query = "UPDATE projects SET binned_at = NULL WHERE id = ?1";
        self.tx.execute(query, [id.0])?;
        Ok(())
    }

    /// Deletes a project that's in the bin, with all its versions. Its files stay, and so do its
    /// jobs, because only others know which those are.
    pub fn delete_project(&self, id: ProjectId) -> Result<(), Error> {
        if find_project(&self.tx, id)?.binned_at.is_none() {
            return Err(Error::Invalid("Only a project in the bin can be deleted."));
        }
        for query in [
            "DELETE FROM pictures WHERE project_id = ?1",
            "DELETE FROM revisions WHERE project_id = ?1",
            "DELETE FROM projects WHERE id = ?1",
        ] {
            self.tx.execute(query, [id.0])?;
        }
        Ok(())
    }

    pub fn create_project(
        &self,
        title: &str,
        scene: &Value,
        operation: &Value,
    ) -> Result<ProjectId, Error> {
        self.tx.execute(
            "INSERT INTO projects (title, current_revision) VALUES (?1, 1)",
            [clean_title(title)?],
        )?;
        let id = ProjectId(self.tx.last_insert_rowid());
        self.insert_revision(id, 1, None, scene, operation, None)?;
        Ok(id)
    }

    /// Adds a project that has a history already. Its versions keep their times, and their numbers,
    /// so undo and redo still know where they lead.
    pub fn bring_project(&self, details: &Details, versions: &[Past]) -> Result<ProjectId, Error> {
        if versions.is_empty() {
            return Err(Error::Invalid("There's nothing in that project."));
        }
        self.tx.execute(
            "INSERT INTO projects (title, current_revision) VALUES (?1, ?2)",
            (clean_title(&details.title)?, versions.len() as i64),
        )?;
        let id = ProjectId(self.tx.last_insert_rowid());
        let mut undos = BTreeSet::new();
        for (number, version) in (1..).zip(versions) {
            let parent = (number > 1).then_some(number - 1);
            let Past {
                scene,
                operation,
                created_at,
            } = version;
            if !leads_back(operation, number, &undos) {
                return Err(Error::Invalid(
                    "That project's versions don't fit together.",
                ));
            }
            if operation["operation"] == UNDO {
                undos.insert(number);
            }
            let time = Some(&created_at[..]).filter(|time| is_time(time));
            self.insert_revision(id, number, parent, scene, operation, time)?;
        }
        self.set_details(id, 1, details)?;
        Ok(id)
    }

    /// Adds a revision, but only if `expected` is still the latest one.
    pub fn revise(
        &self,
        id: ProjectId,
        expected: i64,
        scene: &Value,
        operation: &Value,
    ) -> Result<i64, Error> {
        let current = find_project(&self.tx, id)?.current_revision;
        if current != expected {
            return Err(Error::Stale { expected, current });
        }
        let number = current + 1;
        self.insert_revision(id, number, Some(current), scene, operation, None)?;
        self.tx.execute(
            "UPDATE projects SET current_revision = ?2,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
            (id.0, number),
        )?;
        Ok(number)
    }

    /// Goes back to an earlier revision by adding a new one with the same scene.
    pub fn restore(&self, id: ProjectId, expected: i64, earlier: i64) -> Result<i64, Error> {
        let scene = find_revision(&self.tx, id, earlier)?.scene;
        let operation = json!({ "operation": RESTORE, "revision": earlier });
        self.revise(id, expected, &scene, &operation)
    }

    /// Goes back one change. Nothing is lost: it can be redone, even after a restart.
    pub fn undo(&self, id: ProjectId, expected: i64) -> Result<i64, Error> {
        let (undid, before) = first_with_scene(&self.tx, id, expected)?;
        let before = before.ok_or(Error::Invalid("There's nothing to undo."))?;
        let (first, _) = first_with_scene(&self.tx, id, before)?;
        let scene = find_revision(&self.tx, id, first)?.scene;
        let operation = json!({ "operation": UNDO, "revision": first, "undid": undid });
        self.revise(id, expected, &scene, &operation)
    }

    pub fn redo(&self, id: ProjectId, expected: i64) -> Result<i64, Error> {
        let undo = next_to_cancel(&self.tx, id, expected)?;
        let undo = undo.ok_or(Error::Invalid("There's nothing to redo."))?;
        let to = undone_by(&self.tx, id, undo)?;
        let scene = find_revision(&self.tx, id, to)?.scene;
        // Cancelling this undo leaves whatever could be redone before it.
        let next = match find_operation(&self.tx, id, undo)? {
            (Some(before), _) => next_to_cancel(&self.tx, id, before)?,
            (None, _) => None,
        };
        let operation = json!({ "operation": REDO, "revision": to, "next": next });
        self.revise(id, expected, &scene, &operation)
    }

    fn insert_revision(
        &self,
        id: ProjectId,
        number: i64,
        parent: Option<i64>,
        scene: &Value,
        operation: &Value,
        time: Option<&str>,
    ) -> Result<(), Error> {
        self.tx.execute(
            "INSERT INTO revisions (project_id, number, parent, scene, operation, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ifnull(?6, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')))",
            (
                id.0,
                number,
                parent,
                scene.to_string(),
                operation.to_string(),
                time,
            ),
        )?;
        Ok(())
    }
}
