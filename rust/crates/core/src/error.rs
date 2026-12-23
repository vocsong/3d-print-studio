use std::{fmt, io};

#[derive(Debug)]
pub enum Error {
    /// Another running app has this data folder open.
    InUse,
    /// The data was written by a newer version of Studio.
    NewerData,
    ChangedMigration(String),
    NotFound(&'static str),
    /// The project moved on after this change was prepared.
    Stale {
        expected: i64,
        current: i64,
    },
    EmptyFile,
    TooLarge,
    /// Something typed in can't be used. Says why.
    Invalid(&'static str),
    /// A stored file is missing or no longer matches its fingerprint.
    Damaged,
    DiskFull,
    Cancelled,
    /// Studio is closing. The job starts again next time.
    Closing,
    /// A change tried to use the store directly. Use the methods on [`crate::Changes`] instead.
    Nested,
    /// A job's own explanation of what went wrong. It's shown and saved, so never put text
    /// from another service or library in it.
    Job(String),
    Io(io::Error),
    Database(rusqlite::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InUse => write!(f, "Studio is already open with this data folder."),
            Self::NewerData => write!(f, "A newer version of Studio saved this data."),
            Self::ChangedMigration(name) => {
                write!(
                    f,
                    "Database update {name} doesn't match the one already used."
                )
            }
            Self::NotFound(what) => write!(f, "The {what} wasn't found."),
            Self::Stale { .. } => write!(f, "The project changed. Preview again before applying."),
            Self::EmptyFile => write!(f, "The file is empty."),
            Self::TooLarge => write!(f, "The file is larger than 1 GiB."),
            Self::Invalid(reason) => write!(f, "{reason}"),
            Self::Damaged => write!(f, "A stored file is missing or damaged. Restore a backup."),
            Self::DiskFull => write!(f, "The disk is full. Free some space and try again."),
            Self::Cancelled => write!(f, "The job was cancelled."),
            Self::Closing => write!(f, "Studio is closing."),
            Self::Nested => write!(
                f,
                "Studio tried to read its data in the middle of a change."
            ),
            Self::Job(message) => write!(f, "{message}"),
            Self::Io(error) => write!(f, "Studio couldn't use a file: {error}"),
            Self::Database(error) => write!(f, "Studio couldn't use its database: {error}"),
            Self::Json(error) => write!(f, "Saved data couldn't be read: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// What to save when a job fails. Errors from files, the database or other libraries can
    /// quote anything, even a key, so only their general kind is kept.
    pub(crate) fn saved_message(&self) -> String {
        match self {
            Self::Io(error) => format!("A file couldn't be used: {}.", error.kind()),
            Self::Database(_) => "The database couldn't be used.".to_owned(),
            Self::Json(_) => "Saved data couldn't be read.".to_owned(),
            other => other.to_string(),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Io(error),
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DiskFull) => Self::DiskFull,
            _ => Self::Database(error),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}
