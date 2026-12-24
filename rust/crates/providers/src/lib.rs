//! Services on the web that the user chose: model sites, and later AI. All of them are off until the
//! user turns them on.

pub mod bookmarks;
pub mod chat;
mod connections;
mod link;
mod notes;
mod page;
mod public;
pub mod search;
pub mod web;

pub use connections::{
    ChatConnection, ChatPlace, Connection, Connections, MOST as MOST_KEY, Service,
};
pub use link::Link;
pub use notes::{MOST as MOST_NOTE, MOST_EVIDENCE, Notes};
pub use page::{Page, Site};
pub use public::PublicWeb;
pub use search::Search;
