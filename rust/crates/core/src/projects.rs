//! Projects are a chain of revisions. Every change, including undo, adds one.

use crate::{Changes, Error, ProjectId, Store, library::clean_title, read_json};
use rusqlite::{Connection, OptionalExtension as _, Row};
use serde_json::{Value, json};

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Revision {
    pub number: i64,
    pub parent: Option<i64>,
    pub scene: Value,
    pub operation: Value,
}

pub(crate) const COLUMNS: &str =
    "id, title, current_revision, collection, tags, details_version, updated_at";

pub(crate) fn read_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId(row.get(0)?),
        title: row.get(1)?,
        current_revision: row.get(2)?,
        collection: row.get(3)?,
        tags: read_json(4, &row.get::<_, String>(4)?)?,
        details_version: row.get(5)?,
        updated_at: row.get(6)?,
    })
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

/// A revision without its scene, for a list.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub number: i64,
    /// What made it.
    pub operation: Value,
    /// Such as `2026-12-23T08:15:30.123Z`.
    pub created_at: String,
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

/// Undoing and redoing each add a revision that repeats an earlier scene, and say which. This
/// follows them back to the one that first had the scene.
///
/// Every step goes to a lower number, so it always ends.
fn first_with_scene(
    db: &Connection,
    id: ProjectId,
    mut number: i64,
) -> Result<(i64, Option<i64>), Error> {
    loop {
        let (parent, operation) = find_operation(db, id, number)?;
        let kind = operation["operation"].as_str();
        match operation["revision"].as_i64() {
            Some(earlier) if matches!(kind, Some(UNDO | REDO)) && earlier < number => {
                number = earlier;
            }
            _ => return Ok((number, parent)),
        }
    }
}

fn find_steps(db: &Connection, id: ProjectId, current: i64) -> Result<Steps, Error> {
    let (_, undo) = first_with_scene(db, id, current)?;
    // Redo goes back to what the last undo left. After a redo, that's the undo before it.
    let (mut number, mut redo) = (current, None);
    loop {
        let (_, operation) = find_operation(db, id, number)?;
        match (operation["operation"].as_str(), operation["undid"].as_i64()) {
            (Some(UNDO), Some(undid)) => {
                redo = Some(undid);
                break;
            }
            (Some(REDO), Some(undid)) if undid < number => match find_operation(db, id, undid)? {
                (Some(before), _) if before < number => number = before,
                _ => break,
            },
            _ => break,
        }
    }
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

    /// Most recently changed first.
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
        self.insert_revision(id, 1, None, scene, operation)?;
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
        self.insert_revision(id, number, Some(current), scene, operation)?;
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
        let to = find_steps(&self.tx, id, expected)?.undo;
        let to = to.ok_or(Error::Invalid("There's nothing to undo."))?;
        let scene = find_revision(&self.tx, id, to)?.scene;
        // What's undone is the change itself, not an earlier undo or redo of it.
        let (undid, _) = first_with_scene(&self.tx, id, expected)?;
        let operation = json!({ "operation": UNDO, "revision": to, "undid": undid });
        self.revise(id, expected, &scene, &operation)
    }

    pub fn redo(&self, id: ProjectId, expected: i64) -> Result<i64, Error> {
        let to = find_steps(&self.tx, id, expected)?.redo;
        let to = to.ok_or(Error::Invalid("There's nothing to redo."))?;
        let scene = find_revision(&self.tx, id, to)?.scene;
        // The undo that this one cancels out.
        let undid = self.last_undo(id, expected)?;
        let operation = json!({ "operation": REDO, "revision": to, "undid": undid });
        self.revise(id, expected, &scene, &operation)
    }

    /// The undo that redo would cancel out next.
    fn last_undo(&self, id: ProjectId, mut number: i64) -> Result<i64, Error> {
        loop {
            let (_, operation) = find_operation(&self.tx, id, number)?;
            let undid = operation["undid"].as_i64();
            match (operation["operation"].as_str(), undid) {
                (Some(REDO), Some(undo)) if undo < number => {
                    let (before, _) = find_operation(&self.tx, id, undo)?;
                    number = before.ok_or(Error::NotFound("revision"))?;
                }
                _ => return Ok(number),
            }
        }
    }

    fn insert_revision(
        &self,
        id: ProjectId,
        number: i64,
        parent: Option<i64>,
        scene: &Value,
        operation: &Value,
    ) -> Result<(), Error> {
        self.tx.execute(
            "INSERT INTO revisions (project_id, number, parent, scene, operation)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                id.0,
                number,
                parent,
                scene.to_string(),
                operation.to_string(),
            ),
        )?;
        Ok(())
    }
}
