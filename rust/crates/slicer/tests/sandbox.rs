//! What a program in the sandbox can and can't do.
#![cfg(windows)]

use std::{
    fs,
    net::{TcpListener, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use studio_slicer::sandbox::{Ended, Limits, Trouble, run};

const PROGRAM: &str = env!("CARGO_BIN_EXE_sandbox-probe-for-tests");
const HOST: &str = env!("CARGO_BIN_EXE_slicer-worker-for-tests");
const LIMITS: Limits = Limits {
    time: Duration::from_secs(30),
    memory: 256 * 1024 * 1024,
    output: 100_000,
};

/// A folder with the program in it, because a sandboxed one can't be read from anywhere else.
fn stage(folder: &Path) -> PathBuf {
    let stage = folder.join("stage");
    fs::create_dir(&stage).unwrap();
    fs::copy(PROGRAM, stage.join("program.exe")).unwrap();
    stage
}

fn name(test: &str) -> String {
    format!("vocs.slice.test.{test}.{}", std::process::id())
}

fn go(test: &str, arguments: &[&str], limits: &Limits) -> (Result<Ended, Trouble>, Duration) {
    let folder = tempfile::tempdir().unwrap();
    let stage = stage(folder.path());
    let started = Instant::now();
    let ended = run(
        &stage.join("program.exe"),
        arguments,
        &stage,
        &name(test),
        limits,
    );
    let took = started.elapsed();
    // Nothing holds on to anything in there any more.
    fs::remove_dir_all(&stage).unwrap();
    (ended, took)
}

#[test]
fn a_program_in_it_is_cut_off_from_everything() {
    let folder = tempfile::tempdir().unwrap();
    let secret = folder.path().join("secret.txt");
    fs::write(&secret, "for my eyes only").unwrap();
    let elsewhere = folder.path().join("elsewhere.txt");
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let ear = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let patience = Some(Duration::from_secs(1));
    ear.set_read_timeout(patience).unwrap();
    let hears = || ear.recv(&mut [0; 16]).is_ok();
    let ear_port = ear.local_addr().unwrap().port().to_string();
    let arguments = [
        "look",
        &port,
        &ear_port,
        secret.to_str().unwrap(),
        elsewhere.to_str().unwrap(),
    ];
    // Outside the sandbox all of it works, so the test would notice if the program was broken.
    let free = Command::new(PROGRAM)
        .args(arguments)
        .current_dir(folder.path())
        .output()
        .unwrap();
    let said = String::from_utf8(free.stdout).unwrap();
    for what in ["connects", "reads", "lists", "writes", "starts", "works"] {
        assert!(said.contains(&format!("{what} true")), "{said}");
    }
    assert!(hears());
    fs::remove_file(&elsewhere).unwrap();

    let ended = go("look", &arguments, &LIMITS).0.unwrap();
    println!("{}", ended.output);
    for what in ["connects", "reads", "lists", "writes", "starts"] {
        assert!(ended.output.contains(&format!("{what} false")), "{what}");
    }
    assert!(ended.output.contains("works true"));
    assert!(!elsewhere.exists() && !hears());
    // Only what it needs, and nothing about this computer's user.
    let known = ended.output.lines().find(|line| line.starts_with("knows"));
    let mut known: Vec<_> = known.unwrap().split(' ').skip(1).collect();
    known.sort_unstable();
    assert_eq!(
        known,
        [
            "APPDATA",
            "HOME",
            "HOMEDRIVE",
            "HOMEPATH",
            "LOCALAPPDATA",
            "PATH",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "WINDIR"
        ]
    );
    assert_eq!((ended.code, ended.errors.trim()), (7, "and that's it"));
}

#[test]
fn a_program_that_goes_too_far_is_stopped() {
    let short = Limits {
        time: Duration::from_secs(2),
        ..LIMITS
    };
    let (ended, took) = go("wait", &["wait"], &short);
    assert!(matches!(ended, Err(Trouble::TooLong)), "{ended:?}");
    assert!((2..20).contains(&took.as_secs()), "{took:?}");

    let (ended, took) = go("talk", &["talk"], &LIMITS);
    assert!(matches!(ended, Err(Trouble::TooMuchOutput)), "{ended:?}");
    assert!(took.as_secs() < 20);

    let (ended, took) = go("window", &["window"], &LIMITS);
    assert!(matches!(ended, Err(Trouble::Window)), "{ended:?}");
    assert!(took.as_secs() < 20);

    let ended = go("eat", &["eat"], &LIMITS).0.unwrap();
    let bites: usize = ended.output.trim().parse().unwrap();
    assert!((4..16).contains(&bites), "{bites} bites of 16 MiB");
}

/// On a second drive, people may usually change what's in a folder, but not who may use it.
#[test]
fn it_also_works_on_another_drive() {
    let folder = tempfile::tempdir().unwrap();
    let set = Command::new("icacls.exe")
        .arg(folder.path())
        .args(["/inheritance:r", "/grant", "*S-1-5-11:(OI)(CI)M", "/Q"])
        .output()
        .unwrap();
    assert!(set.status.success(), "{set:?}");
    let stage = stage(folder.path());
    let ended = run(
        &stage.join("program.exe"),
        &["look", "9", "9", "nothing", "nothing"],
        &stage,
        &name("drive"),
        &LIMITS,
    );
    assert!(ended.unwrap().output.contains("works true"));
}

/// If Studio crashes, or its helper is stopped, the slicer must not go on by itself.
#[test]
fn it_ends_together_with_the_one_that_started_it() {
    let folder = tempfile::tempdir().unwrap();
    let stage = stage(folder.path());
    let container = name("host");
    let mut host = Command::new(HOST)
        .args([stage.to_str().unwrap(), &container])
        .spawn()
        .unwrap();
    let beats = || fs::metadata(stage.join("beats.txt")).map_or(0, |facts| facts.len());
    let started = Instant::now();
    while beats() < 5 {
        assert!(started.elapsed().as_secs() < 30, "it never started");
        thread::sleep(Duration::from_millis(20));
    }
    host.kill().unwrap();
    host.wait().unwrap();
    // Windows ends it right after, but not in the same moment.
    let started = Instant::now();
    loop {
        let before = beats();
        thread::sleep(Duration::from_millis(300));
        if beats() == before {
            break;
        }
        assert!(started.elapsed().as_secs() < 10, "it goes on by itself");
    }
    studio_slicer::sandbox::remove_container(&container);
    // The same name can be used again, because nothing is left of it.
    let ended = run(
        &stage.join("program.exe"),
        &["eat"],
        &stage,
        &container,
        &LIMITS,
    );
    // The files with what it said are still there from before, so this can't start.
    assert!(matches!(ended, Err(Trouble::Unavailable(_))), "{ended:?}");
}

#[test]
fn what_cannot_be_started_is_an_error() {
    let folder = tempfile::tempdir().unwrap();
    let stage = stage(folder.path());
    let missing = run(
        &stage.join("nothing.exe"),
        &[],
        &stage,
        &name("none"),
        &LIMITS,
    );
    assert!(
        matches!(missing, Err(Trouble::Unavailable(_))),
        "{missing:?}"
    );
}
