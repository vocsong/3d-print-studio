//! Files that somebody opens while Studio is running. The system starts another Studio for them, but
//! only one can use the library. So the new one passes them on to the one that's there, and ends.

use crate::{Places, refuse};
use std::{
    fs::{self, File},
    io::Write as _,
    path::PathBuf,
    thread::sleep,
    time::{Duration, Instant},
};
use studio_core::{Error, new_name, place_file};

/// Where the notes are, in the folder where this system keeps what apps save.
const FOLDER: &str = "to-open";
const ENDING: &str = "json";
/// How long the other Studio may take. It looks twice a second.
const PATIENCE: Duration = Duration::from_secs(10);
/// Whoever wrote an older one is gone.
const FRESH: Duration = Duration::from_secs(60);

impl Places {
    /// Asks the Studio that's running to open these files. With none, it only comes to the front.
    /// Says whether it took them.
    pub fn pass_on(&self, files: &[PathBuf]) -> Result<bool, Error> {
        self.pass_on_within(files, PATIENCE)
    }

    fn pass_on_within(&self, files: &[PathBuf], patience: Duration) -> Result<bool, Error> {
        let folder = self.usual().join(FOLDER);
        fs::create_dir_all(&folder)?;
        let text = serde_json::to_vec(files)
            .map_err(|_| refuse("That file has a name that Studio can't use."))?;
        let note = folder.join(new_name()).with_extension(ENDING);
        let write = |file: &mut File| Ok(file.write_all(&text)?);
        place_file(&note, write, &|| Ok(()))?;
        let since = Instant::now();
        while note.exists() {
            if since.elapsed() > patience {
                // If it can't be deleted, the other one has just taken it.
                return Ok(fs::remove_file(&note).is_err());
            }
            sleep(Duration::from_millis(50));
        }
        Ok(true)
    }

    /// What others passed on since the last time, or `None` if nobody did.
    pub fn passed_on(&self) -> Option<Vec<PathBuf>> {
        let mut files = None;
        for entry in fs::read_dir(self.usual().join(FOLDER)).ok()?.flatten() {
            let path = entry.path();
            // What's still being written has another ending.
            if path.extension().is_none_or(|ending| ending != ENDING) {
                continue;
            }
            let written = entry.metadata().and_then(|known| known.modified());
            let text = fs::read(&path);
            // Only then it's ours. Otherwise the other one doesn't wait any more.
            if fs::remove_file(&path).is_err() {
                continue;
            }
            let fresh = written.is_ok_and(|time| time.elapsed().is_ok_and(|age| age < FRESH));
            if let (true, Ok(text)) = (fresh, text)
                && let Ok(mut new) = serde_json::from_slice::<Vec<PathBuf>>(&text)
            {
                files.get_or_insert_with(Vec::new).append(&mut new);
            }
        }
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{thread, time::SystemTime};

    #[test]
    fn files_are_passed_on_once() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::new(folder.path().join("not there yet"));
        assert_eq!(places.passed_on(), None);
        let long = Duration::from_secs(30);
        let files = [folder.path().join("Größe 2.stl"), PathBuf::from("lamp.3mf")];
        thread::scope(|scope| {
            for some in [&files[..], &[]] {
                let other = scope.spawn(|| places.pass_on_within(some, long).unwrap());
                let taken = loop {
                    if let Some(taken) = places.passed_on() {
                        break taken;
                    }
                    thread::yield_now();
                };
                assert_eq!(taken, some);
                assert!(other.join().unwrap());
                assert_eq!(places.passed_on(), None);
            }
        });
        // Nobody is there.
        let short = Duration::from_millis(1);
        assert!(!places.pass_on_within(&files, short).unwrap());
        assert_eq!(places.passed_on(), None);
    }

    #[test]
    fn old_notes_and_other_files_open_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::new(folder.path().to_owned());
        let notes = folder.path().join(FOLDER);
        fs::create_dir(&notes).unwrap();
        fs::write(notes.join("notes.txt"), "mine").unwrap();
        fs::write(notes.join("broken.json"), "{").unwrap();
        fs::write(notes.join("old.json"), r#"["lamp.stl"]"#).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(3600);
        let old = File::options()
            .write(true)
            .open(notes.join("old.json"))
            .unwrap();
        old.set_modified(long_ago).unwrap();
        drop(old);
        assert_eq!(places.passed_on(), None);
        let left: Vec<_> = fs::read_dir(&notes).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert!(notes.join("notes.txt").exists());
    }
}
