//! Printers: what they're doing, what's waiting to be printed, and sending it.
//!
//! One rule comes before everything else. An order that may have reached a printer is never sent
//! again, whatever happens: a lost answer, a crash, or a backup that's restored. Studio notes that
//! it's about to send an order before it does. If it's not clear afterwards what became of it,
//! somebody has to look.

mod device;
pub mod link;
mod mqtt;
mod obstacle;
pub mod p2s;
mod printers;
pub mod records;
mod report;
pub mod simulator;

pub use device::{Basis, Ended, FRESH, ORDER_WITHIN, START_WITHIN};
pub use obstacle::Obstacle;
pub use printers::{Connect, Needs, News, Past, PastPrint, Printers, View};

use std::sync::Arc;

/// Seconds since 1970. Tests have their own.
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;
