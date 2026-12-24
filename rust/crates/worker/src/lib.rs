//! Runs risky work in a second copy of the program.
//!
//! If a damaged file or an impossible shape crashes a C++ library, uses too much memory or never
//! finishes, only that copy stops. It's a safety net, not a sandbox: it runs with the same rights
//! as the app.
//!
//! The two sides share one folder. The app writes `task.json` and the input files. The worker
//! writes what it makes to `files`, and then `reply.json`.

mod files;

pub use files::{Files, MAX_OUTPUT_BYTES, Output, library_kind};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    env, fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};
use studio_core::Error;

/// Start the program with this and a folder to make it the worker.
pub const WORKER_FLAG: &str = "--worker";

const TOO_MUCH_MEMORY: u8 = 75;
const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(200),
            // Writing a 3MF file with four million triangles takes more than half of this.
            memory_bytes: 6 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Task {
    kind: String,
    request: Value,
    memory_bytes: usize,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Made(Value),
    Refused(String),
    DiskFull,
}

/// Why the worker couldn't do its task.
#[derive(Debug)]
pub enum Failure {
    /// Something about the file or the request, in words for the user.
    Refused(String),
    Io(io::Error),
}

impl Failure {
    pub fn refused(reason: impl ToString) -> Self {
        Self::Refused(reason.to_string())
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Self {
        Self::Io(error.into())
    }
}

/// Does one kind of task. Gets the kind, the request, the folder with the input files, and a
/// place for the files it makes.
pub type Work = fn(&str, Value, &Path, &mut Output) -> Result<Value, Failure>;

fn problem(message: &str) -> Error {
    Error::Job(message.to_owned())
}

/// For an answer that contradicts itself, or names files it shouldn't.
pub fn nonsense() -> Error {
    problem("Studio's helper gave an answer that doesn't make sense.")
}

/// The program that does the work.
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

    /// Does one task in `folder`, which must be empty. Calls `check` often, and stops as soon as
    /// it fails.
    pub fn run<T: DeserializeOwned>(
        &self,
        kind: &str,
        request: &impl Serialize,
        inputs: &[(&str, &[u8])],
        folder: &Path,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<(T, Files), Error> {
        let files = folder.join("files");
        fs::create_dir(&files)?;
        let place = files.canonicalize()?;
        for (name, bytes) in inputs {
            fs::write(folder.join(name), bytes)?;
        }
        let task = Task {
            kind: kind.to_owned(),
            request: serde_json::to_value(request)?,
            memory_bytes: self.limits.memory_bytes,
        };
        fs::write(folder.join("task.json"), serde_json::to_vec(&task)?)?;

        let mut command = Command::new(&self.program);
        let kept = ["PATH", "SystemRoot"].into_iter();
        command
            .arg(WORKER_FLAG)
            .arg(folder)
            .current_dir(folder)
            // The worker reads files from strangers, so it doesn't get to see what the app knows.
            .env_clear()
            .envs(kept.filter_map(|name| Some((name, env::var_os(name)?))))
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
                    "This took too long. Try a smaller or simpler model.",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        };
        if status.code() == Some(TOO_MUCH_MEMORY.into()) {
            return Err(problem(
                "This needs too much memory. Split or simplify the model first.",
            ));
        }
        // The worker has ended, so nothing changes under us from here. It could still have
        // swapped a folder for a link to somewhere else.
        if files.canonicalize().ok() != Some(place) {
            return Err(nonsense());
        }
        let reply = match load(&folder.join("reply.json")) {
            Ok(reply) if status.success() => reply,
            _ => {
                return Err(problem(
                    "Studio's helper stopped before it finished. The model may be damaged.",
                ));
            }
        };
        match reply {
            Reply::Made(made) => {
                let made = serde_json::from_value(made).map_err(|_| nonsense())?;
                Ok((made, Files::new(files)))
            }
            Reply::Refused(reason) => Err(Error::Job(reason)),
            Reply::DiskFull => Err(Error::DiskFull),
        }
    }
}

fn load<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    // Opening anything but a plain file, such as a pipe, could wait forever.
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// What the worker process does. `main` returns this.
pub fn run_worker(folder: &Path, work: Work) -> ExitCode {
    let run = || -> io::Result<()> {
        let task: Task = load(&folder.join("task.json"))?;
        guard_worker(task.memory_bytes);
        let mut output = Output::new(folder.join("files"));
        let reply = match work(&task.kind, task.request, folder, &mut output) {
            Ok(made) => Reply::Made(made),
            Err(Failure::Refused(reason)) => Reply::Refused(reason),
            Err(Failure::Io(error)) if is_disk_full(&error) => Reply::DiskFull,
            Err(Failure::Io(error)) => return Err(error),
        };
        // An unfinished reply can't be mistaken for a whole one: it isn't complete JSON, and the
        // worker doesn't end well.
        fs::write(folder.join("reply.json"), serde_json::to_vec(&reply)?)
    };
    match run() {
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
