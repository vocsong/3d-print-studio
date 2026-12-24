//! Services on the web that the user chose: model sites, and later AI. All of them are off until the
//! user turns them on.

mod link;
mod public;
pub mod web;

pub use link::Link;
pub use public::PublicWeb;
