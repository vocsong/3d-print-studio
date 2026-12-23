//! Lets one thread at a time use OCCT. It sets itself up the first time it's used, and two threads
//! doing that at once can crash the program. See `tests/threads.rs`.

use std::{
    cell::Cell,
    sync::{Mutex, MutexGuard, PoisonError},
};

static TURN: Mutex<()> = Mutex::new(());
thread_local!(static MINE: Cell<bool> = const { Cell::new(false) });

/// While a thread has this, the others wait.
pub struct Turn(Option<MutexGuard<'static, ()>>);

/// Waits until OCCT is free. A thread that already has its turn just goes on.
pub fn take() -> Turn {
    if MINE.replace(true) {
        return Turn(None);
    }
    // The lock guards no data of ours, so a panic leaves nothing half done.
    Turn(Some(TURN.lock().unwrap_or_else(PoisonError::into_inner)))
}

impl Drop for Turn {
    fn drop(&mut self) {
        if self.0.is_some() {
            MINE.set(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicU32, Ordering},
        thread,
    };

    #[test]
    fn only_one_thread_has_a_turn_and_it_can_take_another() {
        let (inside, most) = (AtomicU32::new(0), AtomicU32::new(0));
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..200 {
                        let _turn = take();
                        let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(now, Ordering::SeqCst);
                        drop(take());
                        thread::yield_now();
                        inside.fetch_sub(1, Ordering::SeqCst);
                    }
                });
            }
        });
        assert_eq!(most.into_inner(), 1);
    }
}
