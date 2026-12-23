//! OCCT sets itself up the first time it's used. If two threads do that at once, it crashes about
//! 1 time in 35. A program has only one first time, so this starts itself many times.

use std::{env, process::Command, thread};
use studio_cad::Solid;

const FIRST_USE: &str = "STUDIO_CAD_FIRST_USE";

#[test]
fn two_threads_can_be_the_first_to_use_it() {
    if env::var_os(FIRST_USE).is_some() {
        let file = include_bytes!("../../../../tests/fixtures/solid-bounds-cylinder.step");
        let read = || drop(Solid::from_step(file).unwrap());
        thread::scope(|scope| {
            scope.spawn(read);
            scope.spawn(read);
        });
        return;
    }
    let program = env::current_exe().unwrap();
    let try_it = || {
        let ended = Command::new(&program).env(FIRST_USE, "1").output().unwrap();
        assert!(ended.status.success(), "{}", ended.status);
    };
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| (0..16).for_each(|_| try_it()));
        }
    });
}
