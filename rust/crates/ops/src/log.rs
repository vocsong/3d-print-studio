//! When Studio started, closed and crashed. A program with a window has nobody to tell otherwise.
//!
//! Only words that are fixed in the program get in it. What's put together while it runs could have
//! a name, a path or even a key in it.

use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    panic::{self, PanicHookInfo},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};
use studio_core::{Error, day};

const NAME: &str = "studio.log";
const DAY: i64 = 86_400;
/// After that nobody asks about it any more.
const KEPT: i64 = 30 * DAY;
const MOST_LINES: usize = 300;
const CLOSED: &str = "closed";

#[derive(Debug, Clone)]
pub struct Log {
    path: PathBuf,
}

/// The one of the library that this program has open.
static OPEN: Mutex<Option<Log>> = Mutex::new(None);

impl Log {
    /// The one that goes with the library in this folder.
    pub fn new(folder: &Path) -> Self {
        Self {
            path: folder.join(NAME),
        }
    }

    /// Everything in it, the oldest first. Each line starts with the time, in UTC.
    pub fn lines(&self) -> Vec<String> {
        let text = fs::read(&self.path).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        text.lines().map(str::to_owned).collect()
    }

    /// The library is open. What's too old is forgotten.
    pub fn opened(&self) {
        let lines = self.lines();
        let oldest = day(now() - KEPT);
        let new = lines.iter().filter(|line| line[..] >= oldest[..]);
        let new: Vec<_> = new.cloned().collect();
        let kept = &new[new.len().saturating_sub(MOST_LINES)..];
        if kept.len() < lines.len() {
            let mut text = kept.join("\n");
            text.push('\n');
            // It's only a log. If this fails, it's longer than it has to be.
            let _ = fs::write(&self.path, text);
        }
        let ended = lines.last().is_none_or(|line| line.ends_with(CLOSED));
        self.note(if ended {
            "opened"
        } else {
            "opened. The last time it didn't close the usual way"
        });
        *OPEN.lock().unwrap_or_else(PoisonError::into_inner) = Some(self.clone());
    }

    pub fn did_not_open(&self, error: &Error) {
        let why = match error {
            Error::Io(error) => format!("a file: {}", error.kind()),
            Error::Database(error) => match error.sqlite_error_code() {
                Some(code) => format!("the database: {code:?}"),
                None => "the database".to_owned(),
            },
            Error::Json(_) => "saved data".to_owned(),
            Error::Job(_) => "something else".to_owned(),
            // These are always the same.
            fixed => fixed.to_string(),
        };
        self.note(&format!("the library didn't open: {why}"));
    }

    fn note(&self, what: &str) {
        let now = now();
        let second = now.rem_euclid(DAY);
        let line = format!(
            "{} {:02}:{:02}:{:02} {} {what}\n",
            day(now),
            second / 3600,
            second / 60 % 60,
            second % 60,
            env!("CARGO_PKG_VERSION"),
        );
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path);
        // There's nobody to tell if this fails.
        let _ = file.and_then(|mut file| file.write_all(line.as_bytes()));
    }
}

/// The library isn't open any more, if it was.
pub fn closed() {
    let log = OPEN.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(log) = log {
        log.note(CLOSED);
    }
}

/// From now on the log says where this program crashes, as long as a library is open. Everything
/// else that happens then still does.
pub fn watch() {
    let before = panic::take_hook();
    panic::set_hook(Box::new(move |crash| {
        // If that's where it crashed, waiting would never end.
        if let Ok(open) = OPEN.try_lock()
            && let Some(log) = &*open
        {
            log.note(&describe(crash));
        }
        before(crash);
    }));
}

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |time| time.as_secs() as i64)
}

fn describe(crash: &PanicHookInfo<'_>) -> String {
    let place = crash.location().map_or("somewhere".to_owned(), |place| {
        format!("{}:{}", short(place.file()), place.line())
    });
    // Anything else was put together at that moment.
    match crash.payload().downcast_ref::<&'static str>() {
        Some(what) => format!("crashed at {place}: {}", what.replace(['\r', '\n'], " ")),
        None => format!("crashed at {place}"),
    }
}

/// A source file without where it was on the computer that built this.
fn short(file: &str) -> String {
    let file = file.replace('\\', "/");
    if let Some((_, rest)) = file.split_once("/registry/src/") {
        // The next part only says which registry.
        return rest
            .split_once('/')
            .map_or(rest, |(_, rest)| rest)
            .to_owned();
    }
    if let Some((_, rest)) = file.split_once("/library/") {
        return format!("library/{rest}");
    }
    if file.starts_with('/') || file.contains(':') {
        return file.rsplit('/').next().unwrap_or_default().to_owned();
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    /// Only one library is open in a program, so these take turns.
    static TURN: Mutex<()> = Mutex::new(());

    #[test]
    fn a_source_file_does_not_say_who_built_it() {
        for (file, said) in [
            ("app\\src\\view\\draw.rs", "app/src/view/draw.rs"),
            (
                "C:\\Users\\somebody\\.cargo\\registry\\src\\index.crates.io-1949cf8c6b5b557f\\egui-0.38.1\\src\\ui.rs",
                "egui-0.38.1/src/ui.rs",
            ),
            (
                "/rustc/58cf8f9c35/library/core/src/option.rs",
                "library/core/src/option.rs",
            ),
            ("/home/somebody/thing/src/lib.rs", "lib.rs"),
            ("D:/somebody/thing/src/lib.rs", "lib.rs"),
        ] {
            assert_eq!(short(file), said);
        }
    }

    #[test]
    fn it_says_how_the_last_time_ended() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let log = Log::new(folder.path());
        let said = |log: &Log| {
            let lines = log.lines();
            let words = lines.iter().map(|line| {
                let (time, rest) = line.split_at("2026-12-24 10:20:30 ".len());
                assert!(time.starts_with("20") && time.ends_with(' '), "{line}");
                rest.split_once(' ').unwrap().1.to_owned()
            });
            words.collect::<Vec<_>>()
        };
        log.opened();
        closed();
        // One that didn't have it open says nothing at its end.
        closed();
        let secret = io::Error::other("D:/somebody/library is odd");
        log.did_not_open(&Error::Io(secret));
        log.did_not_open(&Error::Job("somebody's lamp".to_owned()));
        log.did_not_open(&Error::InUse);
        log.opened();
        assert_eq!(
            said(&log),
            [
                "opened",
                "closed",
                "the library didn't open: a file: other error",
                "the library didn't open: something else",
                "the library didn't open: Studio is already open with this data folder.",
                "opened. The last time it didn't close the usual way",
            ]
        );
    }

    #[test]
    fn old_lines_are_forgotten() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let log = Log::new(folder.path());
        let line = |seconds: i64, what: &str| format!("{} 10:20:30 0.1.0 {what}\n", day(seconds));
        let mut text = line(now() - 40 * DAY, "old") + &line(now() - 20 * DAY, "newer");
        fs::write(folder.path().join(NAME), &text).unwrap();
        log.opened();
        assert_eq!(log.lines().len(), 2);
        assert!(log.lines()[0].ends_with("newer"));
        for _ in 0..500 {
            text += &line(now(), "again");
        }
        fs::write(folder.path().join(NAME), &text).unwrap();
        log.opened();
        assert_eq!(log.lines().len(), MOST_LINES + 1);
    }
}
