//! Keys and printer codes live in the system's own store: Keychain on macOS, Credential
//! Manager on Windows. The database may hold a secret's name, never its value.

use std::{
    collections::HashMap,
    fmt,
    sync::{Mutex, PoisonError},
};

/// A key or access code. It can't be printed or turned into JSON by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The value itself. Only pass it to the service it belongs to.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

/// Why the system store refused. Its own message is left out, as it might quote the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretError {
    /// Locked, or this session isn't allowed to use it.
    NoAccess,
    TooLong,
    Other,
}

impl From<keyring::Error> for SecretError {
    fn from(error: keyring::Error) -> Self {
        match error {
            keyring::Error::NoStorageAccess(_) => Self::NoAccess,
            keyring::Error::TooLong(..) => Self::TooLong,
            _ => Self::Other,
        }
    }
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoAccess => "The system's password store is locked or refused access.",
            Self::TooLong => "The key is too long for the system's password store.",
            Self::Other => "The system's password store didn't work.",
        })
    }
}

impl std::error::Error for SecretError {}

pub trait Secrets: Send + Sync {
    fn set(&self, name: &str, secret: &Secret) -> Result<(), SecretError>;
    fn get(&self, name: &str) -> Result<Option<Secret>, SecretError>;
    /// Succeeds if there was nothing to delete.
    fn delete(&self, name: &str) -> Result<(), SecretError>;
}

pub struct SystemSecrets {
    service: String,
}

impl SystemSecrets {
    /// `service` keeps separate data folders from sharing keys.
    pub fn new(service: &str) -> Self {
        Self {
            service: service.to_owned(),
        }
    }

    fn entry(&self, name: &str) -> Result<keyring::Entry, SecretError> {
        Ok(keyring::Entry::new(&self.service, name)?)
    }
}

impl Secrets for SystemSecrets {
    fn set(&self, name: &str, secret: &Secret) -> Result<(), SecretError> {
        Ok(self.entry(name)?.set_password(secret.reveal())?)
    }

    fn get(&self, name: &str) -> Result<Option<Secret>, SecretError> {
        match self.entry(name)?.get_password() {
            Ok(value) => Ok(Some(Secret(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn delete(&self, name: &str) -> Result<(), SecretError> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// For tests. Everything is forgotten when it's dropped.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, Secret>>);

impl MemorySecrets {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Secret>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Secrets for MemorySecrets {
    fn set(&self, name: &str, secret: &Secret) -> Result<(), SecretError> {
        self.map().insert(name.to_owned(), secret.clone());
        Ok(())
    }

    fn get(&self, name: &str) -> Result<Option<Secret>, SecretError> {
        Ok(self.map().get(name).cloned())
    }

    fn delete(&self, name: &str) -> Result<(), SecretError> {
        self.map().remove(name);
        Ok(())
    }
}
