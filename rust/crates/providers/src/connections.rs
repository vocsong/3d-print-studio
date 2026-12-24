//! Which services the user turned on. Each needs a key of the user's own, and is off until then. The
//! database only knows the key's name in the system's password store.

use crate::{
    link::Link,
    made::needs_key,
    web::{Problem, Why},
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, PoisonError};
use studio_core::{Changes, Error, Secret, Secrets, Store, new_name};

/// The most letters in a key.
pub const MOST: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Service {
    /// Searches its own models.
    MyMiniFactory,
    /// Searches the web, so it finds models on every site.
    Brave,
    /// A language model that suggests changes. Many companies have one that's asked in the same way.
    Chat,
    /// Makes models from words and pictures, for credits.
    Meshy,
}

impl Service {
    /// Those that look for models.
    pub const SEARCH: [Self; 2] = [Self::Brave, Self::MyMiniFactory];

    pub fn name(self) -> &'static str {
        match self {
            Self::MyMiniFactory => "MyMiniFactory",
            Self::Brave => "Brave Search",
            Self::Chat => "The language model",
            Self::Meshy => "Meshy",
        }
    }

    /// What it's called in the library.
    fn id(self) -> &'static str {
        match self {
            Self::MyMiniFactory => "myminifactory",
            Self::Brave => "brave",
            Self::Chat => "chat",
            Self::Meshy => "meshy",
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
    /// Where a language model is, and which one.
    #[serde(default)]
    place: Option<ChatPlace>,
    /// The most that making models may cost.
    #[serde(default)]
    limits: Limits,
}

/// How many credits making models may cost at most. Days and months begin at midnight UTC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub each: Option<u32>,
    pub day: Option<u32>,
    pub month: Option<u32>,
}

/// Everything about Meshy that an order needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshyConnection {
    pub on: bool,
    pub has_key: bool,
    pub limits: Limits,
    /// Whoever agrees to pay something agrees to this version only.
    pub version: String,
    /// What the key is called.
    pub(crate) key: Option<String>,
}

/// Which language model to ask, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPlace {
    /// Up to the version, such as `https://api.openai.com/v1`.
    pub url: String,
    pub model: String,
}

impl Default for ChatPlace {
    fn default() -> Self {
        Self {
            url: "https://api.openai.com/v1".to_owned(),
            model: String::new(),
        }
    }
}

impl ChatPlace {
    /// The same place, written in the only way that counts, or what's wrong with it.
    fn checked(&self) -> Result<Self, &'static str> {
        const PARTS: usize = 8;
        let link = Link::read(self.url.trim()).filter(|link| link.secure);
        let link = link.filter(|_| !self.url.contains(['?', '#']));
        let link = link.ok_or(
            "The address has to start with https:// and be on the public web, without a port, a \
             question or a name to log in with.",
        )?;
        let path = link.path.trim_end_matches('/');
        let plain = |c: char| c.is_ascii_alphanumeric() || "_~.-".contains(c);
        let part =
            |part: &str| !part.is_empty() && !matches!(part, "." | "..") && part.chars().all(plain);
        let parts: Vec<_> = path.split('/').skip(1).collect();
        if parts.len() > PARTS || !parts.into_iter().all(part) {
            return Err("That address has something in it that doesn't belong there.");
        }
        let model = self.model.trim();
        let plain = |c: char| c.is_ascii_alphanumeric() || "._:/-".contains(c);
        let begins = model.starts_with(|c: char| c.is_ascii_alphanumeric());
        if !begins || model.len() > 120 || !model.chars().all(plain) {
            return Err("Fill in the name of a model, as its company writes it.");
        }
        Ok(Self {
            url: format!("https://{}{path}", link.host),
            model: model.to_owned(),
        })
    }

    pub fn host(&self) -> &str {
        let rest = self.url.strip_prefix("https://").unwrap_or(&self.url);
        rest.split('/').next().unwrap_or(rest)
    }
}

/// Everything about a language model that a question needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatConnection {
    pub on: bool,
    pub has_key: bool,
    pub place: ChatPlace,
    /// Whoever agrees to send something agrees to this version only.
    pub version: String,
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

const BAD_KEY: &str = "A key has up to 1,024 letters, digits and signs, and no spaces.";

fn setting(service: Service) -> String {
    format!("connection.{}", service.id())
}

/// Turns a service off and forgets its key, in a library that isn't in use yet.
pub(crate) fn disconnect(changes: &Changes<'_>, service: Service) -> Result<(), Error> {
    let saved: Option<Saved> = changes.setting(&setting(service))?;
    let Some(mut saved) = saved else {
        return Ok(());
    };
    (saved.on, saved.key, saved.version) = (false, None, new_name());
    changes.save_setting(&setting(service), &saved)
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
        let other_key = new_key.is_some() || new.key != old.key;
        if service == Service::Meshy && other_key && needs_key(&self.store)? {
            let text = "Meshy is still making something with this key. Wait until that's done.";
            return Err(Error::Job(text.to_owned()));
        }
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
            return Err(Error::Job(BAD_KEY.to_owned()));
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

    pub fn meshy(&self) -> Result<MeshyConnection, Error> {
        let Saved {
            on,
            key,
            version,
            limits,
            ..
        } = self.saved(Service::Meshy)?;
        Ok(MeshyConnection {
            on: on && key.is_some(),
            has_key: key.is_some(),
            limits,
            version,
            key,
        })
    }

    /// Says how much Meshy may cost at most.
    pub fn set_limits(&self, limits: Limits) -> Result<(), Error> {
        self.change(Service::Meshy, None, |saved| {
            saved.limits = limits;
            Ok(())
        })
    }

    pub fn chat(&self) -> Result<ChatConnection, Error> {
        let saved = self.saved(Service::Chat)?;
        let ready = saved.key.is_some() && saved.place.is_some();
        Ok(ChatConnection {
            on: saved.on && ready,
            has_key: saved.key.is_some(),
            place: saved.place.unwrap_or_default(),
            version: saved.version,
        })
    }

    /// Says where the language model is, and turns it on. A key only goes to the address that it was
    /// filled in for.
    pub fn turn_on_chat(&self, place: &ChatPlace, key: Option<&Secret>) -> Result<(), Error> {
        let refuse = |text: &str| Error::Job(text.to_owned());
        let place = place.checked().map_err(refuse)?;
        if let Some(key) = key {
            if !is_key(key.reveal()) {
                return Err(refuse(BAD_KEY));
            }
            if [&place.url, &place.model]
                .iter()
                .any(|text| text.contains(key.reveal()))
            {
                return Err(refuse(
                    "The key doesn't belong in the address or the model's name.",
                ));
            }
        }
        self.change(Service::Chat, key, |saved| {
            let old = saved.place.replace(place.clone());
            let moved = old.is_some_and(|old| old.url != place.url);
            if key.is_none() && (moved || saved.key.is_none()) {
                let text = if moved {
                    "Fill in the key for the new address. The old one doesn't go there."
                } else {
                    "It needs a key first."
                };
                return Err(refuse(text));
            }
            saved.on = true;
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
