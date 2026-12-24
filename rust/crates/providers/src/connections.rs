//! Which services the user turned on. Each needs a key of the user's own, and is off until then. The
//! database only knows the key's name in the system's password store.

use crate::web::{Problem, Why};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, PoisonError};
use studio_core::{Error, Secret, Secrets, Store, new_name};

/// The most letters in a key.
pub const MOST: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Service {
    /// Searches its own models.
    MyMiniFactory,
    /// Searches the web, so it finds models on every site.
    Brave,
}

impl Service {
    pub const ALL: [Self; 2] = [Self::Brave, Self::MyMiniFactory];

    pub fn name(self) -> &'static str {
        match self {
            Self::MyMiniFactory => "MyMiniFactory",
            Self::Brave => "Brave Search",
        }
    }

    /// What it's called in the library.
    fn id(self) -> &'static str {
        match self {
            Self::MyMiniFactory => "myminifactory",
            Self::Brave => "brave",
        }
    }
}

/// What's saved about a service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    on: bool,
    /// What its key is called in the password store.
    key: Option<String>,
    /// Changes whenever something else does. What the user agreed to before then doesn't count.
    version: String,
}

/// A service as a screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub on: bool,
    pub has_key: bool,
}

pub struct Connections {
    store: Arc<Store>,
    secrets: Arc<dyn Secrets>,
    /// One change at a time.
    changing: Mutex<()>,
}

fn setting(service: Service) -> String {
    format!("connection.{}", service.id())
}

fn is_key(text: &str) -> bool {
    (1..=MOST).contains(&text.len()) && text.bytes().all(|b| (33..127).contains(&b))
}

impl Connections {
    pub fn new(store: Arc<Store>, secrets: Arc<dyn Secrets>) -> Self {
        Self {
            store,
            secrets,
            changing: Mutex::default(),
        }
    }

    fn saved(&self, service: Service) -> Result<Saved, Error> {
        let saved = self.store.setting(&setting(service))?;
        Ok(saved.unwrap_or_default())
    }

    pub fn get(&self, service: Service) -> Result<Connection, Error> {
        let Saved { on, key, .. } = self.saved(service)?;
        Ok(Connection {
            on: on && key.is_some(),
            has_key: key.is_some(),
        })
    }

    /// Puts something new in place of what's saved. A key that's no longer used is deleted.
    fn change(
        &self,
        service: Service,
        new_key: Option<&Secret>,
        change: impl FnOnce(&mut Saved) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let _one = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let old = self.saved(service)?;
        let mut new = old.clone();
        change(&mut new)?;
        if let Some(secret) = new_key {
            let name = format!("service-{}-{}", service.id(), new_name());
            let kept = self.secrets.set(&name, secret);
            kept.map_err(|error| Error::Job(error.to_string()))?;
            new.key = Some(name);
        }
        if new == old {
            return Ok(());
        }
        new.version = new_name();
        let saved = self
            .store
            .save(|changes| changes.save_setting(&setting(service), &new));
        // Whichever isn't used now. If the password store doesn't let go of it, nothing knows its
        // name any more.
        let unused = if saved.is_ok() { &old.key } else { &new.key };
        let used = if saved.is_ok() { &new.key } else { &old.key };
        if let Some(name) = unused.as_ref().filter(|_| unused != used) {
            let _ = self.secrets.delete(name);
        }
        saved
    }

    /// Without a new key, the one that's there is used.
    pub fn turn_on(&self, service: Service, key: Option<&Secret>) -> Result<(), Error> {
        if let Some(key) = key
            && !is_key(key.reveal())
        {
            let text = "A key has up to 1,024 letters, digits and signs, and no spaces.";
            return Err(Error::Job(text.to_owned()));
        }
        self.change(service, key, |saved| {
            if key.is_none() && saved.key.is_none() {
                let text = format!("{} needs a key first.", service.name());
                return Err(Error::Job(text));
            }
            saved.on = true;
            Ok(())
        })
    }

    pub fn turn_off(&self, service: Service) -> Result<(), Error> {
        self.change(service, None, |saved| {
            saved.on = false;
            Ok(())
        })
    }

    /// Turns it off too.
    pub fn forget_key(&self, service: Service) -> Result<(), Error> {
        self.change(service, None, |saved| {
            (saved.on, saved.key) = (false, None);
            Ok(())
        })
    }

    /// The key of a service that's on. It's read each time, so it isn't kept in memory.
    pub(crate) fn key(&self, service: Service) -> Result<Secret, Problem> {
        let saved = self.saved(service).unwrap_or_default();
        let name = saved.key.filter(|_| saved.on).ok_or(Why::Off)?;
        let key = self.secrets.get(&name).ok().flatten();
        Ok(key.filter(|key| is_key(key.reveal())).ok_or(Why::NoKey)?)
    }
}
