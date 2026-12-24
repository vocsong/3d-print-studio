//! Model pages on the sites that Studio knows. A link is only recognized here. Nothing on those
//! pages is ever opened or copied: people get the files there themselves.

use crate::link::{Link, escaped, unescaped};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Site {
    MakerWorld,
    Printables,
    Thingiverse,
    Cults3d,
    MyMiniFactory,
    Thangs,
}

impl Site {
    pub const ALL: [Self; 6] = [
        Self::MakerWorld,
        Self::Printables,
        Self::Thingiverse,
        Self::Cults3d,
        Self::MyMiniFactory,
        Self::Thangs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::MakerWorld => "MakerWorld",
            Self::Printables => "Printables",
            Self::Thingiverse => "Thingiverse",
            Self::Cults3d => "Cults3D",
            Self::MyMiniFactory => "MyMiniFactory",
            Self::Thangs => "Thangs",
        }
    }

    /// Without the `www.` that some of them have in front.
    pub fn host(self) -> &'static str {
        match self {
            Self::MakerWorld => "makerworld.com",
            Self::Printables => "printables.com",
            Self::Thingiverse => "thingiverse.com",
            Self::Cults3d => "cults3d.com",
            Self::MyMiniFactory => "myminifactory.com",
            Self::Thangs => "thangs.com",
        }
    }

    fn of(host: &str) -> Option<Self> {
        let host = host.strip_prefix("www.").unwrap_or(host);
        Self::ALL.into_iter().find(|site| site.host() == host)
    }

    /// The start of every link to it.
    fn start(self) -> String {
        let www = match self {
            Self::Printables | Self::Thingiverse | Self::MyMiniFactory => "www.",
            Self::MakerWorld | Self::Cults3d | Self::Thangs => "",
        };
        format!("https://{www}{}", self.host())
    }
}

/// The page of one model. However a link to it was written, this is always the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Page {
    pub site: Site,
    /// What the site calls the model.
    pub id: String,
    url: String,
}

const LANGUAGES: [&str; 14] = [
    "en", "de", "es", "fr", "it", "ja", "ko", "pt", "ru", "zh", "zh-cn", "zh-tw", "cs", "pl",
];
/// Parts of a page that have links of their own.
const PARTS: [&str; 4] = ["files", "comments", "makes", "remixes"];
/// How long the names in a Thangs link can be, in bytes.
const MOST_OF_A_MAKER: usize = 240;
const MOST_OF_A_NAME: usize = 700;

fn is_number(text: &str) -> bool {
    (1..=18).contains(&text.len())
        && !text.starts_with('0')
        && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_name(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    (1..=300).contains(&text.len())
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text.bytes().all(plain)
}

/// The number in `123` or `123-low-profile-clip`.
fn number(text: &str) -> Option<&str> {
    let (number, name) = text
        .split_once('-')
        .map_or((text, None), |(a, b)| (a, Some(b)));
    (is_number(number) && name.is_none_or(is_name)).then_some(number)
}

/// Whether a character can't be seen, or could make text look like something else.
pub(crate) fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{AD}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}'
            | '\u{890}'..='\u{891}' | '\u{8E2}' | '\u{180E}' | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{E000}'..='\u{F8FF}'
            | '\u{FEFF}' | '\u{FFF0}'..='\u{FFFB}' | '\u{FFFE}'..='\u{FFFF}' | '\u{110BD}'
            | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}' | '\u{F0000}'..)
}

/// A name in a Thangs link, which can be in any language.
fn any_name(text: &str, most: usize) -> Option<String> {
    let name = unescaped(text)?;
    let odd = |c: char| "/\\#?%".contains(c) || is_hidden(c);
    let good = name.len() <= most
        && !name.trim().is_empty()
        && !matches!(&name[..], "." | "..")
        && !name.contains(odd);
    good.then(|| escaped(&name))
}

impl Page {
    /// Recognizes a link that somebody copied, without going there.
    pub fn read(text: &str) -> Option<Self> {
        let link = Link::read(text)?;
        let site = Site::of(&link.host)?;
        let page = link.page();
        let page = page.strip_suffix('/').unwrap_or(page);
        let parts: Vec<&str> = page.strip_prefix('/')?.split('/').collect();
        let language = |part: &str| LANGUAGES.contains(&part);
        let (id, path) = match site {
            Site::MakerWorld => match parts[..] {
                [first, "models", model] if language(first) => {
                    let id = number(model)?;
                    (id.to_owned(), format!("/en/models/{id}"))
                }
                _ => return None,
            },
            Site::Printables => {
                let parts = match &parts[..] {
                    [first, rest @ ..] if language(first) => rest,
                    parts => parts,
                };
                let model = match parts {
                    ["model", model] => model,
                    ["model", model, part] if PARTS.contains(part) => model,
                    _ => return None,
                };
                let id = number(model)?;
                (id.to_owned(), format!("/model/{id}"))
            }
            Site::Thingiverse => {
                let thing = match &parts[..] {
                    [thing] => thing,
                    [thing, part] if PARTS.contains(part) => thing,
                    _ => return None,
                };
                let id = thing.strip_prefix("thing:").filter(|id| is_number(id))?;
                (id.to_owned(), format!("/thing:{id}"))
            }
            Site::Cults3d => match parts[..] {
                [first, "3d-model", kind, name] if language(first) && is_name(name) => {
                    let letters = kind.bytes().all(|b| b.is_ascii_lowercase());
                    if !letters || !(2..=24).contains(&kind.len()) {
                        return None;
                    }
                    let id = name.to_ascii_lowercase();
                    let path = format!("/en/3d-model/{kind}/{id}");
                    (id, path)
                }
                _ => return None,
            },
            Site::MyMiniFactory => match parts[..] {
                ["object", object] => {
                    let object = object.strip_prefix("3d-print-")?.to_ascii_lowercase();
                    let (name, id) = object
                        .rsplit_once('-')
                        .map_or((None, &object[..]), |(name, id)| (Some(name), id));
                    if !is_number(id) || !name.is_none_or(is_name) {
                        return None;
                    }
                    (id.to_owned(), format!("/object/3d-print-{object}"))
                }
                _ => return None,
            },
            Site::Thangs => match parts[..] {
                ["designer", maker, "3d-model", model] => {
                    let (name, id) = model.rsplit_once('-')?;
                    if !is_number(id) {
                        return None;
                    }
                    let maker = any_name(maker, MOST_OF_A_MAKER)?;
                    let name = any_name(name, MOST_OF_A_NAME)?;
                    let path = format!("/designer/{maker}/3d-model/{name}-{id}");
                    (id.to_owned(), path)
                }
                _ => return None,
            },
        };
        let url = site.start() + &path;
        Some(Self { site, id, url })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether both are the same model. The rest of a link can have changed since.
    pub fn is_same(&self, other: &Self) -> bool {
        self.site == other.site && self.id == other.id
    }
}

impl TryFrom<String> for Page {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::read(&text).ok_or("not a model page")
    }
}

impl From<Page> for String {
    fn from(page: Page) -> Self {
        page.url
    }
}

impl fmt::Display for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url)
    }
}
