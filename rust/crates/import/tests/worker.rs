//! The worker on its own, so tests don't need the whole app. A few made-up inputs make it
//! misbehave the way a damaged or hostile file might.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::Duration,
};

fn main() -> ExitCode {
    let folder = PathBuf::from(env::args_os().nth(2).expect("a folder"));
    let input = fs::read(folder.join("input")).unwrap();
    match input.as_slice() {
        b"crash" => std::process::abort(),
        b"hang" => {
            studio_worker::guard_worker(usize::MAX);
            fs::write(folder.join("hanging"), "").unwrap();
            thread::sleep(Duration::from_secs(600));
        }
        b"eat memory" => {
            studio_worker::guard_worker(200 * 1024 * 1024);
            let mut eaten = Vec::new();
            for _ in 0..600 {
                eaten.push(vec![1u8; 1024 * 1024]);
                thread::sleep(Duration::from_millis(2));
            }
            thread::sleep(Duration::from_secs(5));
        }
        _ => {}
    }
    if let Some(reply) = input.strip_prefix(b"large reply ") {
        // Three files that are fine one by one. Sparse, so they take no space until copied.
        for digit in ["a", "b", "c"] {
            let name = format!("files/{}.stl", digit.repeat(64));
            let file = fs::File::create(folder.join(name)).unwrap();
            file.set_len(50 * 1024 * 1024).unwrap();
        }
        fs::write(folder.join("reply.json"), reply).unwrap();
        return ExitCode::SUCCESS;
    }
    if let Some(reply) = input.strip_prefix(b"honest files ") {
        // One triangle, under two names.
        let mesh = studio_mesh::Mesh::new(
            &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            &[[0, 1, 2]],
        );
        for end in ["stl", "uv"] {
            let name = format!("files/{}.{end}", "a".repeat(64));
            fs::write(folder.join(name), mesh.as_ref().unwrap().to_stl()).unwrap();
        }
        fs::write(folder.join("reply.json"), reply).unwrap();
        return ExitCode::SUCCESS;
    }
    if let Some(reply) = input.strip_prefix(b"linked reply ") {
        let elsewhere = folder.join("elsewhere");
        fs::rename(folder.join("files"), &elsewhere).unwrap();
        fs::write(elsewhere.join(format!("{}.stl", "a".repeat(64))), "x").unwrap();
        link_folder(&elsewhere, &folder.join("files"));
        fs::write(folder.join("reply.json"), reply).unwrap();
        return ExitCode::SUCCESS;
    }
    if input == b"reply is a folder" {
        fs::create_dir(folder.join("reply.json")).unwrap();
        return ExitCode::SUCCESS;
    }
    #[cfg(unix)]
    if input == b"reply is a pipe" {
        let made = std::process::Command::new("/usr/bin/mkfifo")
            .arg(folder.join("reply.json"))
            .status();
        assert!(made.unwrap().success());
        return ExitCode::SUCCESS;
    }
    if let Some(reply) = input.strip_prefix(b"reply ") {
        fs::write(folder.join("reply.json"), reply).unwrap();
        return ExitCode::SUCCESS;
    }
    studio_worker::run_worker(&folder, |_, request, folder, output| {
        studio_import::work(request, folder, output)
    })
}

#[cfg(unix)]
fn link_folder(to: &Path, from: &Path) {
    std::os::unix::fs::symlink(to, from).unwrap();
}

/// A junction, because Windows lets anyone make one of those.
#[cfg(windows)]
fn link_folder(to: &Path, from: &Path) {
    let shell = Path::new(&env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
    let made = std::process::Command::new(shell)
        .args(["/c", "mklink", "/J"])
        .args([from, to])
        .stdout(std::process::Stdio::null())
        .status();
    assert!(made.unwrap().success());
}
