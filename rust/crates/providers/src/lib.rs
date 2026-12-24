//! Services on the web that the user chose: model sites, and later AI. All of them are off until the
//! user turns them on.

pub mod bookmarks;
pub mod chat;
mod connections;
mod link;
pub mod made;
mod meshy;
mod notes;
mod page;
mod public;
pub mod search;
pub mod web;

pub use connections::{
    ChatConnection, ChatPlace, Connection, Connections, Limits, MOST as MOST_KEY, MeshyConnection,
    Service,
};
pub use link::Link;
pub use meshy::{
    MAKERS, MOST_PICTURE, MOST_WORDS, Maker, PRICES, PRICES_FROM, Picture as WishPicture, Wanted,
};
pub use notes::{MOST as MOST_NOTE, MOST_EVIDENCE, Notes};
pub use page::{Page, Site};
pub use public::PublicWeb;
pub use search::Search;
