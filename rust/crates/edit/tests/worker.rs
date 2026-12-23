//! The helper on its own, so tests don't need the whole app. A new part with one of these names
//! makes it misbehave the way a hostile file might.

use serde_json::json;
use std::{env, path::PathBuf, process::ExitCode, thread, time::Duration};

fn main() -> ExitCode {
    let folder = PathBuf::from(env::args_os().nth(2).expect("a folder"));
    studio_worker::run_worker(&folder, |_, request, folder, output| {
        let name = request["edit"]["name"].as_str().map(str::to_owned);
        if name.as_deref() == Some("hangs") {
            thread::sleep(Duration::from_secs(600));
        }
        let mut made = studio_edit::work(request, folder, output)?;
        let object = &mut made["scene"]["objects"][0];
        match name.as_deref() {
            Some("points at another file") => object["mesh"] = json!(1),
            Some("has no size") => object["bounds"]["max"] = json!([-1.0, -1.0, -1.0]),
            _ => {}
        }
        Ok(made)
    })
}
