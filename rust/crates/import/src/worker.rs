//! The worker process, and the side that starts it and waits for it.
//!
//! The two share one folder. The app writes `request.json` and `input`. The worker writes the
//! files it makes to `files`, and then `reply.json`.

use crate::read::{Output, ReadError, Request, read};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};
use studio_core::Error;
use studio_scene::Scene;

/// Start the program with this and a folder to make it the worker.
pub const WORKER_FLAG: &str = "--import-worker";

const TOO_MUCH_MEMORY: u8 = 75;
const MAX_REPLY_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(200),
            memory_bytes: 3 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Task {
    request: Request,
    memory_bytes: usize,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Made(Scene<String>),
    Refused(String),
    DiskFull,
}

fn problem(message: &str) -> Error {
    Error::Job(message.to_owned())
}

pub(crate) fn nonsense() -> Error {
    problem("The model reader gave an answer that doesn't make sense.")
}

/// The program that reads model files.
#[derive(Debug, Clone)]
pub struct Worker {
    pub program: PathBuf,
    pub limits: Limits,
}

/// Never leaves a worker running, whatever happens to the app's side.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // Both fail only if it already ended.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Worker {
    /// This same program.
    pub fn this_program() -> io::Result<Self> {
        Ok(Self {
            program: env::current_exe()?,
            limits: Limits::default(),
        })
    }

    /// Has the worker read `input`. Calls `check` often, and stops as soon as it fails.
    ///
    /// Returns the scene and the folder that holds its files.
    pub(crate) fn run(
        &self,
        request: Request,
        input: &[u8],
        folder: &Path,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<(Scene<String>, PathBuf), Error> {
        let files = folder.join("files");
        fs::create_dir(&files)?;
        let place = files.canonicalize()?;
        fs::write(folder.join("input"), input)?;
        let task = Task {
            request,
            memory_bytes: self.limits.memory_bytes,
        };
        fs::write(folder.join("request.json"), serde_json::to_vec(&task)?)?;

        let mut command = Command::new(&self.program);
        command
            .arg(WORKER_FLAG)
            .arg(folder)
            .current_dir(folder)
            // The worker reads files from strangers, so it doesn't get to see what the app knows.
            .env_clear()
            .envs(
                ["PATH", "SystemRoot"]
                    .into_iter()
                    .filter_map(|name| Some((name, env::var_os(name)?))),
            )
            .envs(["TMP", "TEMP", "TMPDIR"].map(|name| (name, folder)))
            // The worker stops when this closes, so it can't outlive the app.
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let deadline = Instant::now() + self.limits.time;
        let mut running = Running(command.spawn()?);
        let status = loop {
            check()?;
            if let Some(status) = running.0.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                return Err(problem(
                    "Reading the model took too long. Try a smaller or simpler one.",
                ));
            }
            thread::sleep(Duration::from_millis(20));
        };
        if status.code() == Some(TOO_MUCH_MEMORY.into()) {
            return Err(problem(
                "The model needs too much memory. Split or simplify it first.",
            ));
        }
        // The worker has ended, so nothing changes under us from here. It could still have
        // swapped a folder for a link to somewhere else.
        if files.canonicalize().ok() != Some(place) {
            return Err(nonsense());
        }
        let reply = match load(&folder.join("reply.json"), MAX_REPLY_BYTES) {
            Ok(reply) if status.success() => reply,
            _ => {
                return Err(problem(
                    "The model reader stopped before it finished. The file may be damaged.",
                ));
            }
        };
        match reply {
            Reply::Made(scene) => {
                scene
                    .check()
                    .map_err(|error| Error::Job(error.to_string()))?;
                Ok((scene, files))
            }
            Reply::Refused(reason) => Err(Error::Job(reason)),
            Reply::DiskFull => Err(Error::DiskFull),
        }
    }
}

fn load<T: DeserializeOwned>(path: &Path, limit: u64) -> io::Result<T> {
    // Opening anything but a plain file, such as a pipe, could wait forever.
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// Opens a file the worker says it wrote, and gives its size. Its name must be one the worker could have chosen,
/// so a worker that a hostile file took over can't point at anything else.
pub(crate) fn open_output(folder: &Path, name: &str) -> Result<(fs::File, u64), Error> {
    let (hash, kind) = name.split_once('.').ok_or_else(nonsense)?;
    let good_hash =
        hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !good_hash || !["stl", "brep", "png", "uv"].contains(&kind) {
        return Err(nonsense());
    }
    let path = folder.join(name);
    let found = fs::symlink_metadata(&path)?;
    if !found.is_file() {
        return Err(nonsense());
    }
    Ok((fs::File::open(path)?, found.len()))
}

/// What the worker process does. `main` returns this.
pub fn run_worker(folder: &Path) -> ExitCode {
    let work = || -> io::Result<()> {
        let task: Task = load(&folder.join("request.json"), 1024 * 1024)?;
        guard_worker(task.memory_bytes);
        let input = fs::read(folder.join("input"))?;
        let mut output = Output::new(folder.join("files"));
        let reply = match read(&input, &task.request, &mut output) {
            Ok(scene) => Reply::Made(scene),
            Err(ReadError::Refused(reason)) => Reply::Refused(reason),
            Err(ReadError::Io(error)) if is_disk_full(&error) => Reply::DiskFull,
            Err(ReadError::Io(error)) => return Err(error),
        };
        // An unfinished reply can't be mistaken for a whole one: it isn't complete JSON, and the
        // worker doesn't end well.
        fs::write(folder.join("reply.json"), serde_json::to_vec(&reply)?)
    };
    match work() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn is_disk_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}

/// Makes this process stop when the app that started it is gone, or when it uses more memory than
/// this. [`run_worker`] calls it first.
pub fn guard_worker(memory_bytes: usize) {
    stop_with_the_app();
    stop_above(memory_bytes);
}

fn stop_with_the_app() {
    thread::spawn(|| {
        // Nothing is ever sent, so this returns only once the app is gone.
        let _ = io::stdin().read(&mut [0]);
        std::process::exit(1);
    });
}

fn stop_above(limit: usize) {
    thread::spawn(move || {
        loop {
            if let Some(used) = memory_stats::memory_stats() {
                // On macOS the other number includes space that was only set aside.
                let used = if cfg!(windows) {
                    used.virtual_mem
                } else {
                    used.physical_mem
                };
                if used > limit {
                    std::process::exit(TOO_MUCH_MEMORY.into());
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    });
}
