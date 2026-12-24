//! Numbers about a library. They don't say what's in it.

use crate::{Error, JobState, Store, hex};
use sha2::{Digest as _, Sha256};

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

/// Settings whose names begin like this are about the backups, and not about the library.
const APART: &str = "backup.";

impl Store {
    /// Stays the same as long as nothing in the library changes.
    pub fn state(&self) -> Result<String, Error> {
        let db = self.db()?;
        let mut all = Sha256::new();
        for query in [
            "SELECT count(*), max(id), '' FROM assets",
            "SELECT count(*), max(id), '' || count(binned_at) || sum(details_version)
                 || max(updated_at) || ifnull(max(binned_at), '') FROM projects",
            "SELECT count(*), max(rowid), '' FROM revisions",
            "SELECT count(*), max(id), max(updated_at) FROM jobs",
            "SELECT count(*), max(id), max(updated_at) FROM records",
        ] {
            let read = |row: &rusqlite::Row<'_>| {
                let numbers: (i64, Option<i64>) = (row.get(0)?, row.get(1)?);
                Ok((numbers, row.get::<_, Option<String>>(2)?))
            };
            all.update(format!("{:?}\n", db.query_row(query, [], read)?));
        }
        let mut query = db.prepare("SELECT name, value FROM settings ORDER BY name")?;
        let settings = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        for setting in settings {
            let (name, value): (String, String) = setting?;
            if !name.starts_with(APART) {
                all.update(format!("{:?}\n", (name, value)));
            }
        }
        Ok(hex(&all.finalize()))
    }

    /// The time where the user is, such as `2026-12-24 10.20.30`. It can be in the name of a file.
    pub fn local_time(&self) -> Result<String, Error> {
        let query = "SELECT strftime('%Y-%m-%d %H.%M.%S', 'now', 'localtime')";
        Ok(self.db()?.query_row(query, [], |row| row.get(0))?)
    }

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
    fn every_change_shows_in_the_state() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut before = store.state().unwrap();
        let mut changed =
            |what: &str, change: &dyn Fn(&crate::Changes<'_>) -> Result<(), Error>| {
                // Times are in milliseconds.
                std::thread::sleep(std::time::Duration::from_millis(3));
                store.save(change).unwrap();
                let now = store.state().unwrap();
                assert_eq!(now, store.state().unwrap(), "{what}");
                std::mem::replace(&mut before, now) != before
            };
        let staged = store.stage(&mut &b"solid"[..], "a.stl", "mesh").unwrap();
        let empty = json!({});
        let id = crate::ProjectId(1);
        assert!(changed("a project", &|c| c
            .create_project("Lamp", &empty, &empty)
            .map(drop)));
        assert!(changed("a version", &|c| c
            .revise(id, 1, &empty, &empty)
            .map(drop)));
        assert!(changed("a file", &|c| c.add_asset(&staged).map(drop)));
        assert!(changed("the bin", &|c| c.put_in_bin(id)));
        assert!(changed("out of the bin", &|c| c.take_out_of_bin(id)));
        assert!(changed("a job", &|c| c
            .queue_job("slice", &empty)
            .map(drop)));
        assert!(changed("a record", &|c| c
            .add_record("printer", None, &1)
            .map(drop)));
        assert!(changed("the record", &|c| c.set_record(
            "printer",
            crate::RecordId(1),
            &2
        )));
        assert!(changed("a setting", &|c| c.save_setting("price", &1)));
        assert!(changed("the setting", &|c| c.save_setting("price", &2)));
        assert!(!changed("a backup", &|c| c.save_setting("backup.done", &1)));
        assert!(!changed("nothing", &|_| Ok(())));
        let time = store.local_time().unwrap();
        assert!(time.len() == 19 && time.starts_with("20"), "{time}");
    }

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
