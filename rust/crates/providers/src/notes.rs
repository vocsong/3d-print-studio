//! What people note about where a model comes from: who made it, and what may be done with it.
//! Studio can't check any of that, so it only keeps the words.

use crate::page::{Page, is_hidden};
use serde::{Deserialize, Serialize};

/// The most letters in a title, a name or a licence.
pub const MOST: usize = 240;
/// The most letters in what shows that the licence is right.
pub const MOST_EVIDENCE: usize = 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    pub title: Option<String>,
    pub creator: Option<String>,
    pub licence: Option<String>,
    /// Where that licence can be read, or how somebody knows.
    pub evidence: Option<String>,
}

impl Notes {
    /// Only plain words, without links. Links in text from elsewhere could lead anywhere. One to a
    /// model page is fine as evidence.
    pub fn cleaned(&self) -> Self {
        let short = |text: &Option<String>| plain(text.as_deref()?, MOST);
        let evidence = |text: &String| match Page::read(text.trim()) {
            Some(page) if page.url().len() <= MOST_EVIDENCE => Some(page.url().to_owned()),
            _ => plain(text, MOST_EVIDENCE),
        };
        Self {
            title: short(&self.title),
            creator: short(&self.creator),
            licence: short(&self.licence),
            evidence: self.evidence.as_ref().and_then(evidence),
        }
    }
}

/// The words in what somebody looks for, without any signs.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    let sign = |c: char| !c.is_alphanumeric() && c != '_';
    text.split(sign).filter(|word| !word.is_empty())
}

/// The words of a text, at most `most` letters, without links. `None` if nothing is left.
fn plain(text: &str, most: usize) -> Option<String> {
    let mut words = String::new();
    for c in text.chars().take(most) {
        // These four count as spaces in some old files.
        if c.is_whitespace() || ('\u{1C}'..='\u{1F}').contains(&c) {
            words.push(' ');
        } else if !is_hidden(c) {
            words.push(c);
        }
    }
    let words = words.split(' ').map(without_link);
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// A word up to where a link starts.
fn without_link(word: &str) -> &str {
    const STARTS: [&str; 9] = [
        "http://",
        "https://",
        "//",
        "www.",
        "javascript:",
        "data:",
        "file:",
        "blob:",
        "mailto:",
    ];
    let part_of_name = |c: char| c.is_alphanumeric() || "_+.-".contains(c);
    let mut before = None;
    for (at, c) in word.char_indices() {
        let rest = &word.as_bytes()[at..];
        let starts = |start: &&str| {
            let own = rest.get(..start.len());
            own.is_some_and(|own| own.eq_ignore_ascii_case(start.as_bytes()))
        };
        // Any other kind of link, such as `steam://…`.
        let other = || {
            let plain = |b: &&u8| b.is_ascii_alphanumeric() || b"+.-".contains(b);
            let name = rest.iter().take_while(plain).count();
            c.is_ascii_alphabetic()
                && !before.is_some_and(part_of_name)
                && rest[name..].starts_with(b"://")
        };
        if STARTS.iter().any(starts) || other() {
            return &word[..at];
        }
        before = Some(c);
    }
    word
}
