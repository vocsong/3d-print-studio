//! What the user chose for the whole app, such as prices. Secrets don't belong here.

use crate::{Changes, Error, Store};
use rusqlite::{Connection, OptionalExtension as _};
use serde::{Serialize, de::DeserializeOwned};

impl Store {
    /// `None` if it was never saved, or if it's from a version that saved something else.
    pub fn setting<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        read(&*self.db()?, name)
    }
}

fn read<T: DeserializeOwned>(db: &Connection, name: &str) -> Result<Option<T>, Error> {
    let query = "SELECT value FROM settings WHERE name = ?1";
    let value: Option<String> = db.query_row(query, [name], |row| row.get(0)).optional()?;
    Ok(value.and_then(|value| serde_json::from_str(&value).ok()))
}

impl Changes<'_> {
    /// See [`Store::setting`].
    pub fn setting<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        read(&self.tx, name)
    }

    pub fn save_setting(&self, name: &str, value: &impl Serialize) -> Result<(), Error> {
        self.tx.execute(
            "INSERT INTO settings (name, value) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET value = excluded.value",
            (name, serde_json::to_string(value)?),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_stay_until_they_change() {
        let folder = tempfile::tempdir().unwrap();
        let open = || Store::open(folder.path()).unwrap();
        let store = open();
        let price = |store: &Store| store.setting::<f64>("price").unwrap();
        assert_eq!(price(&store), None);
        for new in [25.0, 27.5] {
            store.save(|c| c.save_setting("price", &new)).unwrap();
            assert_eq!(price(&store), Some(new));
        }
        drop(store);
        let store = open();
        assert_eq!(price(&store), Some(27.5));
        assert_eq!(store.setting::<f64>("another").unwrap(), None);
        // Something that this version doesn't understand counts as nothing.
        store.save(|c| c.save_setting("price", &"cheap")).unwrap();
        assert_eq!(price(&store), None);
    }
}
