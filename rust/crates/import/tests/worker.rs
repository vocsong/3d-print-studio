//! The worker on its own, so tests don't need the whole app. A few made-up inputs make it
//! misbehave the way a damaged or hostile file might.

use std::{env, fs, path::PathBuf, process::ExitCode, thread, time::Duration};

fn main() -> ExitCode {
    let folder = PathBuf::from(env::args_os().nth(2).expect("a folder"));
    let input = fs::read(folder.join("input")).unwrap();
    match input.as_slice() {
        b"crash" => std::process::abort(),
        b"hang" => {
            studio_import::guard_worker(usize::MAX);
            fs::write(folder.join("hanging"), "").unwrap();
            thread::sleep(Duration::from_secs(600));
        }
        b"eat memory" => {
            studio_import::guard_worker(200 * 1024 * 1024);
            let mut eaten = Vec::new();
            for _ in 0..600 {
                eaten.push(vec![1u8; 1024 * 1024]);
                thread::sleep(Duration::from_millis(2));
            }
            thread::sleep(Duration::from_secs(5));
        }
        _ => {}
    }
    if let Some(reply) = input.strip_prefix(b"reply ") {
        fs::write(folder.join("reply.json"), reply).unwrap();
        return ExitCode::SUCCESS;
    }
    studio_import::run_worker(&folder)
}
