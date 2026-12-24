//! Runs a program that can't reach the network, other files or other programs, and can't outlive
//! Studio.

use std::{io, time::Duration};

#[cfg(windows)]
#[path = "sandbox/windows.rs"]
mod system;

#[cfg(windows)]
pub use system::{remove_container, run};

/// What the program may use.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    /// In bytes.
    pub memory: usize,
    /// What it may say, in bytes.
    pub output: u64,
}

/// How it ended, and what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub code: u32,
    pub output: String,
    pub errors: String,
}

#[derive(Debug)]
pub enum Trouble {
    TooLong,
    TooMuchOutput,
    /// It showed a window, so somebody would have to click something.
    Window,
    /// This computer can't cut it off, so it wasn't started, or it was stopped at once.
    Unavailable(io::Error),
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self::Unavailable(error)
    }
}

#[cfg(not(windows))]
pub fn run(
    _: &std::path::Path,
    _: &[&str],
    _: &std::path::Path,
    _: &str,
    _: &Limits,
) -> Result<Ended, Trouble> {
    Err(Trouble::Unavailable(io::ErrorKind::Unsupported.into()))
}

#[cfg(not(windows))]
pub fn remove_container(_: &str) {}
