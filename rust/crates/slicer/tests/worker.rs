//! The helper on its own, so tests don't need the whole app. It can also start a program in the
//! sandbox, to see what happens when it's stopped itself.

use std::{env, path::PathBuf, process::ExitCode, time::Duration};
use studio_slicer::sandbox::{Limits, run};
use studio_worker::WORKER_FLAG;

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    if let [flag, folder] = &arguments[..]
        && flag == WORKER_FLAG
    {
        return studio_worker::run_worker(&PathBuf::from(folder), |_, request, folder, output| {
            studio_slicer::work(request, folder, output)
        });
    }
    let [stage, container] = &arguments[..] else {
        return ExitCode::FAILURE;
    };
    let (stage, container) = (PathBuf::from(stage), container.to_string_lossy());
    let limits = Limits {
        time: Duration::from_secs(60),
        memory: 256 * 1024 * 1024,
        output: 10_000,
    };
    let program = stage.join("program.exe");
    match run(&program, &["wait"], &stage, &container, &limits) {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
