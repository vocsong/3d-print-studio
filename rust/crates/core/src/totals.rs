//! Numbers about a library, for a report. They don't say what's in it.

use crate::{Error, JobState, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    pub projects: u64,
    pub versions: u64,
    /// How many updates the database had.
    pub updates: u64,
    /// Which version of SQLite this is.
    pub sqlite: String,
    /// How many jobs there are of each kind, in each state.
    pub jobs: Vec<(String, JobState, u64)>,
}

impl Store {
    pub fn totals(&self) -> Result<Totals, Error> {
        let db = self.db()?;
        let count = |table: &str| {
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
        };
        let mut query =
            db.prepare("SELECT kind, state, count(*) FROM jobs GROUP BY 1, 2 ORDER BY 1, 2")?;
        let jobs = query.query_map([], |row| {
            let state: String = row.get(1)?;
            Ok((row.get(0)?, JobState::named(&state), row.get(2)?))
        })?;
        Ok(Totals {
            projects: count("projects")?,
            versions: count("revisions")?,
            updates: count("schema_migrations")?,
            sqlite: rusqlite::version().to_owned(),
            jobs: jobs.collect::<Result<_, _>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn everything_is_counted() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        store
            .save(|c| {
                let id = c.create_project("Lamp", &json!({}), &json!({}))?;
                c.revise(id, 1, &json!({}), &json!({}))?;
                c.queue_job("slice", &json!({}))?;
                c.queue_job("slice", &json!({}))?;
                c.queue_job("import", &json!({}))
            })
            .unwrap();
        store
            .run_next_job("slice", |_| Ok(()), |_, ()| Ok(json!({})))
            .unwrap();
        let totals = store.totals().unwrap();
        assert_eq!((totals.projects, totals.versions), (1, 2));
        assert_eq!(totals.updates, crate::MIGRATIONS.len() as u64);
        assert!(totals.sqlite.starts_with("3."));
        let job = |kind: &str, state| (kind.to_owned(), state, 1);
        let expected = [
            job("import", JobState::Queued),
            job("slice", JobState::Completed),
            job("slice", JobState::Queued),
        ];
        assert_eq!(totals.jobs, expected);
    }
}
