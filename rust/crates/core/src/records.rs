//! Small documents with a number, for things that don't need a table of their own.

use crate::{Changes, Error, RecordId, Store, read_json};
use rusqlite::{Connection, OptionalExtension as _, Row};
use serde::{Serialize, de::DeserializeOwned};

#[derive(Debug, Clone, PartialEq)]
pub struct Record<T> {
    pub id: RecordId,
    pub body: T,
    pub created_at: String,
    pub updated_at: String,
}

/// A record, and the one that it belongs to.
pub type Owned<T> = (Option<RecordId>, Record<T>);

const COLUMNS: &str = "id, body, created_at, updated_at";

fn read<T: DeserializeOwned>(row: &Row<'_>) -> rusqlite::Result<Record<T>> {
    Ok(Record {
        id: RecordId(row.get(0)?),
        body: read_json(1, &row.get::<_, String>(1)?)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
    })
}

fn one<T: DeserializeOwned>(db: &Connection, kind: &str, id: RecordId) -> Result<Record<T>, Error> {
    let query = format!("SELECT {COLUMNS} FROM records WHERE id = ?1 AND kind = ?2");
    db.query_row(&query, (id.0, kind), read)
        .optional()?
        .ok_or(Error::NotFound("record"))
}

fn all<T: DeserializeOwned>(
    db: &Connection,
    kind: &str,
    owner: Option<RecordId>,
) -> Result<Vec<Record<T>>, Error> {
    let mut query = db.prepare(&format!(
        "SELECT {COLUMNS} FROM records WHERE kind = ?1 AND owner IS ?2 ORDER BY id"
    ))?;
    let records = query.query_map((kind, owner.map(|owner| owner.0)), read)?;
    Ok(records.collect::<Result<_, _>>()?)
}

impl Store {
    pub fn record<T: DeserializeOwned>(
        &self,
        kind: &str,
        id: RecordId,
    ) -> Result<Record<T>, Error> {
        one(&*self.db()?, kind, id)
    }

    /// Those that belong to `owner`, or to nothing. Oldest first.
    pub fn records<T: DeserializeOwned>(
        &self,
        kind: &str,
        owner: Option<RecordId>,
    ) -> Result<Vec<Record<T>>, Error> {
        all(&*self.db()?, kind, owner)
    }

    /// Every record of this kind, with what it belongs to. The oldest first.
    pub fn every_record<T: DeserializeOwned>(&self, kind: &str) -> Result<Vec<Owned<T>>, Error> {
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS}, owner FROM records WHERE kind = ?1 ORDER BY id"
        ))?;
        let records = query.query_map([kind], |row| {
            let owner: Option<i64> = row.get(4)?;
            Ok((owner.map(RecordId), read(row)?))
        })?;
        Ok(records.collect::<Result<_, _>>()?)
    }
}

impl Changes<'_> {
    /// Does all of this, or nothing if it fails. Unlike [`Store::save`], what was changed before stays
    /// either way.
    pub fn attempt<T>(&self, change: impl FnOnce(&Self) -> Result<T, Error>) -> Result<T, Error> {
        self.tx.execute_batch("SAVEPOINT attempt")?;
        let done = change(self);
        if done.is_err() {
            self.tx.execute_batch("ROLLBACK TO attempt")?;
        }
        self.tx.execute_batch("RELEASE attempt")?;
        done
    }

    pub fn record<T: DeserializeOwned>(
        &self,
        kind: &str,
        id: RecordId,
    ) -> Result<Record<T>, Error> {
        one(&self.tx, kind, id)
    }

    /// See [`Store::records`].
    pub fn records<T: DeserializeOwned>(
        &self,
        kind: &str,
        owner: Option<RecordId>,
    ) -> Result<Vec<Record<T>>, Error> {
        all(&self.tx, kind, owner)
    }

    pub fn add_record<T: Serialize>(
        &self,
        kind: &str,
        owner: Option<RecordId>,
        body: &T,
    ) -> Result<RecordId, Error> {
        self.tx.execute(
            "INSERT INTO records (kind, owner, body) VALUES (?1, ?2, ?3)",
            (
                kind,
                owner.map(|owner| owner.0),
                serde_json::to_string(body)?,
            ),
        )?;
        Ok(RecordId(self.tx.last_insert_rowid()))
    }

    pub fn set_record<T: Serialize>(
        &self,
        kind: &str,
        id: RecordId,
        body: &T,
    ) -> Result<(), Error> {
        let changed = self.tx.execute(
            "UPDATE records SET body = ?3, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1 AND kind = ?2",
            (id.0, kind, serde_json::to_string(body)?),
        )?;
        if changed == 1 {
            Ok(())
        } else {
            Err(Error::NotFound("record"))
        }
    }

    /// It can't have anything that belongs to it.
    pub fn delete_record(&self, kind: &str, id: RecordId) -> Result<(), Error> {
        let query = "DELETE FROM records WHERE id = ?1 AND kind = ?2";
        if self.tx.execute(query, (id.0, kind))? == 1 {
            Ok(())
        } else {
            Err(Error::NotFound("record"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_found_by_what_they_are_and_belong_to() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let (one, two, print) = store
            .save(|c| {
                let one = c.add_record("printer", None, &"One")?;
                let two = c.add_record("printer", None, &"Two")?;
                let print = c.add_record("print", Some(one), &vec![1, 2])?;
                c.add_record("print", Some(two), &vec![3])?;
                Ok((one, two, print))
            })
            .unwrap();
        let printers: Vec<Record<String>> = store.records("printer", None).unwrap();
        let names: Vec<_> = printers.iter().map(|p| (p.id, &p.body[..])).collect();
        assert_eq!(names, [(one, "One"), (two, "Two")]);
        let prints: Vec<Record<Vec<i32>>> = store.records("print", Some(one)).unwrap();
        assert_eq!(prints.len(), 1);
        assert_eq!((prints[0].id, &prints[0].body[..]), (print, &[1, 2][..]));
        assert!(store.records::<String>("print", None).unwrap().is_empty());

        store
            .save(|c| c.set_record("print", print, &vec![9]))
            .unwrap();
        let changed: Record<Vec<i32>> = store.record("print", print).unwrap();
        assert_eq!(changed.body, [9]);
        assert_eq!(changed.created_at, prints[0].created_at);
        // A number alone isn't enough.
        assert!(matches!(
            store.record::<String>("printer", print),
            Err(Error::NotFound(_))
        ));
        let wrong = store.save(|c| c.set_record("printer", print, &"Three"));
        assert!(matches!(wrong, Err(Error::NotFound(_))));
        // It has to belong to something that's there.
        let orphan = store.save(|c| c.add_record("print", Some(RecordId(999)), &1));
        assert!(orphan.is_err());
        let every: Vec<Owned<Vec<i32>>> = store.every_record("print").unwrap();
        let every: Vec<_> = every
            .iter()
            .map(|(owner, r)| (*owner, &r.body[..]))
            .collect();
        assert_eq!(every, [(Some(one), &[9][..]), (Some(two), &[3][..])]);

        // Something that fails on the side takes nothing else with it.
        let tried = store.save(|c| {
            c.set_record("print", print, &vec![10])?;
            let failed: Result<(), Error> = c.attempt(|c| {
                c.set_record("print", print, &vec![11])?;
                c.set_record("print", RecordId(999), &vec![11])
            });
            assert!(failed.is_err());
            c.attempt(|c| c.set_record("printer", two, &"Second"))
        });
        tried.unwrap();
        assert_eq!(store.record::<Vec<i32>>("print", print).unwrap().body, [10]);
        assert_eq!(
            store.record::<String>("printer", two).unwrap().body,
            "Second"
        );

        let delete = |kind: &str, id| store.save(|c| c.delete_record(kind, id));
        assert!(matches!(delete("printer", print), Err(Error::NotFound(_))));
        // Its print would belong to nothing.
        assert!(delete("printer", two).is_err());
        delete("print", print).unwrap();
        delete("printer", one).unwrap();
        let left: Vec<Record<String>> = store.records("printer", None).unwrap();
        assert_eq!(left.len(), 1);
    }
}
