//! Projects are a chain of revisions. Every change, including undo, adds one.

use crate::{Changes, Error, ProjectId, Store, library::clean_title, read_json};
use rusqlite::{Connection, OptionalExtension as _, Row};
use serde_json::Value;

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
        let operation = serde_json::json!({ "operation": "restore", "revision": earlier });
        self.revise(id, expected, &scene, &operation)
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
