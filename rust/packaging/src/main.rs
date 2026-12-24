//! Makes what people install: a setup program for Windows, and a disk image for a Mac.
//!
//! `cargo run --locked -p studio-packaging` builds Studio and puts it together with everything it
//! needs. The result is in `dist`. With `--try-it`, it's also installed, opened and removed again.
//! `cargo run -p studio-packaging -- icons` draws the icons.

mod icon;
#[cfg_attr(not(windows), allow(dead_code))]
mod libraries;
#[cfg(target_os = "macos")]
mod mac;
mod notices;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use mac as here;
#[cfg(windows)]
use windows as here;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

/// Whatever went wrong. Whoever builds this reads it.
type Problem = Box<dyn std::error::Error>;

const NAME: &str = "Vocs 3D Studio";
/// Files that only Studio has: what their names end with, and what people call them.
const OWN_FILES: [(&str, &str); 2] = [
    ("studio-project", "Studio project"),
    ("studio-backup", "Studio backup"),
];
/// Models, which other programs open too.
const MODELS: [&str; 6] = ["stl", "3mf", "step", "stp", "glb", "gltf"];

/// What's being put together.
struct Build {
    /// The folder with Studio's source code.
    root: PathBuf,
    /// Where the finished files go.
    out: PathBuf,
    /// Studio, as it was built.
    program: PathBuf,
    /// What everybody who gets it should have too.
    notices: PathBuf,
}

/// Runs a program and gives back what it said. It has to end well.
fn run(command: &mut Command) -> Result<String, Problem> {
    let done = command.stderr(Stdio::inherit()).output();
    let done = done.map_err(|error| format!("{command:?} didn't start: {error}"))?;
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    if done.status.success() {
        Ok(said)
    } else {
        Err(format!("{command:?} failed: {}\n{said}", done.status).into())
    }
}

/// Opens the program that was installed, and waits until it has drawn its window.
fn try_it(program: &Path) -> Result<(), Problem> {
    let mut command = Command::new(program);
    command.arg("--check-window").env_clear();
    // Nothing that only somebody who builds software has.
    let system = [
        "SystemRoot",
        "TEMP",
        "TMP",
        "HOME",
        "LOCALAPPDATA",
        "USERPROFILE",
    ];
    for name in system {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env(
        "PATH",
        if cfg!(windows) {
            r"C:\Windows\System32"
        } else {
            "/usr/bin:/bin"
        },
    );
    let said = run(&mut command)?;
    if said.trim() != "window drew" {
        return Err(format!("it said {said:?} instead of drawing its window").into());
    }
    println!("the installed program opens");
    Ok(())
}

/// Lets the program that was installed show a message outside its window.
fn show_a_message(program: &Path) -> Result<(), Problem> {
    let said = run(Command::new(program).arg("--check-message"))?;
    println!("a message: {}", said.trim());
    Ok(())
}

/// The kind of system that this builds for, such as `x86_64-pc-windows-msvc`.
fn system() -> Result<String, Problem> {
    let said = run(Command::new("rustc").arg("-vV"))?;
    let host = said.lines().find_map(|line| line.strip_prefix("host: "));
    Ok(host
        .ok_or("rustc doesn't say what it builds for")?
        .to_owned())
}

/// Where the licence of the CAD library is. The library was unpacked while Studio was built, and it
/// looks different for each system.
fn find_cad_licence(target: &Path) -> Result<PathBuf, Problem> {
    for folder in fs::read_dir(target)? {
        let folder = folder?.path();
        for place in [folder.join("share/doc/opencascade"), folder] {
            if place.join("LICENSE_LGPL_21.txt").is_file() {
                return Ok(place);
            }
        }
    }
    Err(format!("the CAD library's licence isn't in {}", target.display()).into())
}

fn package(arguments: &[String]) -> Result<(), Problem> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()?;
    // Not every tool takes the long form of a path on Windows.
    let root = root
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let root = PathBuf::from(root);
    let out = root.join("dist");
    if out.exists() {
        fs::remove_dir_all(&out)?;
    }
    fs::create_dir_all(&out)?;

    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(&root);
    cargo.args(["build", "--release", "--locked", "-p", "studio-app"]);
    run(&mut cargo)?;
    let target = env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    let target = target.unwrap_or_else(|| root.join("target"));
    let ending = env::consts::EXE_SUFFIX;
    let program = target
        .join("release")
        .join(format!("vocs-3d-studio{ending}"));
    let notices = out.join("Notices.txt");
    let count = notices::write(&root, &system()?, &find_cad_licence(&target)?, &notices)?;
    println!("the notices name {count} packages");

    let build = Build {
        root,
        out,
        program,
        notices,
    };
    let made = here::package(&build, arguments.iter().any(|text| text == "--folder"))?;
    let size = fs::metadata(&made).map_or(0, |known| known.len()) as f64 / 1_048_576.0;
    println!("{} is ready, {size:.1} MB", made.display());
    if arguments.iter().any(|text| text == "--try-it") {
        here::install_and_remove(&made)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/icon");
    let done = if arguments.first().is_some_and(|text| text == "icons") {
        icon::write(&icons)
    } else {
        package(&arguments)
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}
