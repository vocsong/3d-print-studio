//! The helper on its own, so tests don't need the whole app.

use std::{env, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let folder = PathBuf::from(env::args_os().nth(2).expect("a folder"));
    studio_worker::run_worker(&folder, |_, request, folder, output| {
        studio_inspect::measure(request, folder, output)
    })
}
