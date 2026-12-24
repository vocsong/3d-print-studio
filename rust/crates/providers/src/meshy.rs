//! Meshy, which makes models from words or a picture. This only knows how to ask. What may be asked,
//! and what a missing answer means, is decided in `made`.
//!
//! It's version 2 of their API. Version 1, which the Python version uses, stops in March 2027.

use crate::web::{Key, Problem, Request, Web, Why, ask};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    time::Duration,
};
use studio_core::Secret;

const HOST: &str = "api.meshy.ai";
const FILES: &str = "assets.meshy.ai";
/// Where its prices are, and when they were last looked at.
pub const PRICES: &str = "https://docs.meshy.ai/en/api/pricing";
pub const PRICES_FROM: &str = "24 December 2026";
/// The most letters in a wish.
pub const MOST_WORDS: usize = 800;
pub const MOST_PICTURE: u64 = 10 * 1024 * 1024;
/// As large as a file that can be imported.
const MOST_MODEL: u64 = 64 * 1024 * 1024;
const MOST_PREVIEW: u64 = 16 * 1024 * 1024;
/// Fine enough to print, and few enough to import.
const TRIANGLES: u32 = 150_000;
/// Colouring something that's there already.
const COLOURING: u32 = 10;
const TEXTURES: &str = "meshy-7";

/// One of the models that make models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Maker {
    pub id: &'static str,
    pub name: &'static str,
    plain: u32,
    coloured: u32,
}

pub const MAKERS: [Maker; 3] = [
    Maker {
        id: "meshy-7.5",
        name: "Meshy 7.5, the newest",
        plain: 20,
        coloured: 30,
    },
    Maker {
        id: "meshy-7.1",
        name: "Meshy 7.1",
        plain: 20,
        coloured: 30,
    },
    Maker {
        id: "meshy-6-lite",
        name: "Meshy 6 Lite, the cheapest",
        plain: 5,
        coloured: 15,
    },
];

/// What the user wants to have made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
pub enum Wanted {
    Words {
        words: String,
        maker: String,
        colours: bool,
    },
    Picture {
        /// In the library.
        file: i64,
        /// What the user calls it. It isn't sent.
        name: String,
        maker: String,
        colours: bool,
    },
    /// Colours for something that was made before without any.
    Colours {
        /// Which one that is.
        of: i64,
        words: String,
    },
}

impl Wanted {
    /// What it costs, going by the price list. `None` if it can't be ordered any more.
    pub fn credits(&self) -> Option<u32> {
        let (maker, colours) = match self {
            Self::Words { maker, colours, .. } | Self::Picture { maker, colours, .. } => {
                (maker, *colours)
            }
            Self::Colours { .. } => return Some(COLOURING),
        };
        let maker = MAKERS.iter().find(|known| known.id == maker)?;
        Some(if colours { maker.coloured } else { maker.plain })
    }

    pub fn is_coloured(&self) -> bool {
        match self {
            Self::Words { colours, .. } | Self::Picture { colours, .. } => *colours,
            Self::Colours { .. } => true,
        }
    }

    /// The user's own words, if there are any.
    pub fn words(&self) -> Option<&str> {
        match self {
            Self::Words { words, .. } | Self::Colours { words, .. } => Some(words),
            Self::Picture { .. } => None,
        }
    }

    /// Which kind of task it is there.
    fn kind(&self) -> &'static str {
        match self {
            Self::Words { .. } => "text-to-3d",
            Self::Picture { .. } => "image-to-3d",
            Self::Colours { .. } => "retexture",
        }
    }

    /// Everything that's sent. `picture` and `task` are for the kinds that need them.
    pub(crate) fn body(&self, picture: Option<&Picture>, task: Option<&str>) -> Option<Value> {
        let made = |maker: &str, colours: bool| {
            let mut body = json!({
                "ai_model": maker,
                "should_texture": colours,
                "target_formats": ["glb"],
                "moderation": true,
                "auto_size": true,
                "should_remesh": true,
                "target_polycount": TRIANGLES,
            });
            if colours {
                body["texture_model"] = json!(TEXTURES);
                body["texture_resolution"] = json!("2k");
            }
            body
        };
        Some(match self {
            Self::Words {
                words,
                maker,
                colours,
            } => {
                let mut body = made(maker, *colours);
                body["prompt"] = json!(words);
                body
            }
            Self::Picture { maker, colours, .. } => {
                let mut body = made(maker, *colours);
                let Picture { kind, bytes } = picture?;
                let data = BASE64_STANDARD.encode(bytes);
                body["image_url"] = json!(format!("data:{kind};base64,{data}"));
                body
            }
            Self::Colours { words, .. } => json!({
                "input_task_id": task?,
                "texture_prompt": words,
                "texture_model": TEXTURES,
                "texture_resolution": "2k",
                "target_formats": ["glb"],
            }),
        })
    }
}

/// A PNG or JPEG file.
pub struct Picture {
    /// Such as `image/png`.
    kind: &'static str,
    bytes: Vec<u8>,
}

impl Picture {
    /// Looks only at the head of the file, because nobody has to see it here.
    pub fn read(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() as u64 > MOST_PICTURE {
            return None;
        }
        let (kind, [width, height]) = size_of(&bytes)?;
        let fine = |side: u32| (32..=8192).contains(&side);
        let small = u64::from(width) * u64::from(height) <= 32_000_000;
        (fine(width) && fine(height) && small).then_some(Self { kind, bytes })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// What kind of picture it is, and how wide and high.
fn size_of(bytes: &[u8]) -> Option<(&'static str, [u32; 2])> {
    let number = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        let whole = bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82");
        return whole.then_some(("image/png", [number(16)?, number(20)?]));
    }
    if !bytes.starts_with(b"\xff\xd8\xff") || !bytes.ends_with(b"\xff\xd9") {
        return None;
    }
    // The size of a JPEG picture is in one of its first parts.
    let mut at = 2;
    for _ in 0..512 {
        let [0xFF, part, high, low, ..] = *bytes.get(at..)? else {
            return None;
        };
        if part == 0xFF {
            at += 1;
            continue;
        }
        let long = usize::from(u16::from_be_bytes([high, low]));
        if long < 2 || matches!(part, 0xDA | 0xD9) {
            return None;
        }
        if matches!(part, 0xC0..=0xC2) && long >= 8 {
            let side = |at: usize| {
                let side = bytes.get(at..at + 2)?.try_into().ok()?;
                Some(u32::from(u16::from_be_bytes(side)))
            };
            return Some(("image/jpeg", [side(at + 7)?, side(at + 5)?]));
        }
        at += 2 + long;
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Working,
    Done,
    Failed,
}

/// How something is going there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Task {
    pub stage: Stage,
    pub percent: u8,
    pub credits: Option<u32>,
    /// In seconds since 1970, like the next one.
    pub finished: Option<i64>,
    pub expires: Option<i64>,
    /// Links that only work for a few days. They're never saved.
    pub model: Option<String>,
    pub picture: Option<String>,
    /// Why it failed, in Meshy's words.
    pub reason: Option<String>,
    /// How many seconds to wait before asking again.
    pub wait: Option<u32>,
}

/// One of the last things that were ordered there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub task: String,
    /// In seconds since 1970.
    pub since: i64,
    pub words: Option<String>,
}

fn is_task(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    (1..=128).contains(&text.len())
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text.bytes().all(plain)
}

/// The number of something new. A key can't be in it.
fn task_in(value: &Value, key: &Secret) -> Option<String> {
    let task = value["id"].as_str()?;
    (is_task(task) && !task.contains(key.reveal())).then(|| task.to_owned())
}

/// Orders something. This costs money, so nobody may call it twice for one order.
pub(crate) fn order(
    web: &dyn Web,
    key: &Secret,
    wanted: &Wanted,
    body: &Value,
) -> Result<String, Problem> {
    let url = format!("https://{HOST}/openapi/v2/{}", wanted.kind());
    let within = match wanted {
        // Ten megabytes take a while on a slow line. Giving up halfway would leave it unclear.
        Wanted::Picture { .. } => 240,
        _ => 60,
    };
    let (answer, _) = ask(
        web,
        &Request {
            key: Some(Key::Bearer(key)),
            body: Some(body),
            within: Duration::from_secs(within),
            ..Request::new(&url, &[HOST])
        },
    )?;
    Ok(task_in(&answer, key).ok_or(Why::Odd)?)
}

/// Looks how it's going. That's free.
pub(crate) fn look(web: &dyn Web, key: &Secret, task: &str) -> Result<Task, Problem> {
    if !is_task(task) {
        return Err(Why::Odd.into());
    }
    let url = format!("https://{HOST}/openapi/v2/tasks/{task}");
    let (answer, wait) = ask(
        web,
        &Request {
            key: Some(Key::Bearer(key)),
            ..Request::new(&url, &[HOST])
        },
    )?;
    let stage = match answer["status"].as_str() {
        Some("PENDING" | "IN_PROGRESS") => Stage::Working,
        Some("SUCCEEDED") => Stage::Done,
        Some("FAILED" | "CANCELED") => Stage::Failed,
        _ => return Err(Why::Odd.into()),
    };
    if answer["id"] != task {
        return Err(Why::Odd.into());
    }
    let seconds = |value: &Value| value.as_i64().filter(|at| *at > 0).map(|at| at / 1000);
    let link = |value: &Value| value.as_str().map(str::to_owned);
    let output = &answer["output"];
    let credits = answer["consumed_credits"].as_u64();
    Ok(Task {
        stage,
        percent: answer["progress"].as_u64().unwrap_or(0).min(100) as u8,
        credits: credits.and_then(|credits| u32::try_from(credits).ok()),
        finished: seconds(&answer["finished_at"]),
        expires: seconds(&answer["expires_at"]),
        model: link(&output["model_urls"]["glb"]),
        picture: link(&output["thumbnail_url"]),
        reason: link(&answer["task_error"]["message"]),
        wait,
    })
}

/// The last orders of the same kind, newest first. That's free too.
pub(crate) fn recent(web: &dyn Web, key: &Secret, wanted: &Wanted) -> Result<Vec<Listed>, Problem> {
    let url = format!(
        "https://{HOST}/openapi/v2/tasks?type={}&page_size=100",
        wanted.kind()
    );
    let (answer, _) = ask(
        web,
        &Request {
            key: Some(Key::Bearer(key)),
            most: 8 * crate::web::MOST,
            within: Duration::from_secs(20),
            ..Request::new(&url, &[HOST])
        },
    )?;
    let rows = answer["data"].as_array().ok_or(Why::Odd)?;
    let read = |row: &Value| {
        let words = &row["input"][if matches!(wanted, Wanted::Colours { .. }) {
            "texture_prompt"
        } else {
            "prompt"
        }];
        Some(Listed {
            task: task_in(row, key)?,
            since: row["created_at"].as_i64()? / 1000,
            words: words.as_str().map(str::to_owned),
        })
    };
    // One that can't be read could be the one that's looked for.
    let all: Option<Vec<_>> = rows.iter().map(read).collect();
    Ok(all.ok_or(Why::Odd)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    Model,
    Picture,
}

/// Takes what comes for as long as somebody wants it.
struct Taking<'a> {
    bytes: Vec<u8>,
    wanted: &'a dyn Fn() -> bool,
}

impl Write for Taking<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if (self.wanted)() {
            self.bytes.write(bytes)
        } else {
            Err(io::Error::other("nobody wants it any more"))
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Gets a finished file. The key isn't sent along, because the link is all that's needed. It ends
/// early once it isn't `wanted` any more.
pub(crate) fn fetch(
    web: &dyn Web,
    link: &str,
    kind: FileKind,
    wanted: &dyn Fn() -> bool,
) -> Result<Vec<u8>, Problem> {
    let (most, within) = match kind {
        FileKind::Model => (MOST_MODEL, 900),
        FileKind::Picture => (MOST_PREVIEW, 120),
    };
    let mut taking = Taking {
        bytes: Vec::new(),
        wanted,
    };
    web.ask(
        &Request {
            most,
            within: Duration::from_secs(within),
            ..Request::new(link, &[FILES])
        },
        &mut taking,
    )?;
    let bytes = taking.bytes;
    let good = match kind {
        // Only the outside. Everything in it is looked at when it's imported.
        FileKind::Model => {
            let long = bytes.get(8..12).and_then(|long| long.try_into().ok());
            let long = long.map(u32::from_le_bytes).map(|long| long as usize);
            bytes.starts_with(b"glTF\x02\0\0\0") && long == Some(bytes.len())
        }
        FileKind::Picture => size_of(&bytes).is_some(),
    };
    if good {
        Ok(bytes)
    } else {
        Err(Why::Odd.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend(b"\x08\x02\0\0\0rest\0\0\0\0IEND\xaeB`\x82");
        bytes
    }

    fn jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc2\0\x0b\x08".to_vec();
        bytes.extend(height.to_be_bytes());
        bytes.extend(width.to_be_bytes());
        bytes.extend(b"\x01\0\0\0\xff\xda\0\x02picture\xff\xd9");
        bytes
    }

    #[test]
    fn a_picture_is_known_by_its_head() {
        assert_eq!(size_of(&png(640, 480)), Some(("image/png", [640, 480])));
        assert_eq!(size_of(&jpeg(640, 480)), Some(("image/jpeg", [640, 480])));
        let read = |bytes: Vec<u8>| Picture::read(bytes).map(|picture| picture.kind);
        assert_eq!(read(png(32, 32)), Some("image/png"));
        assert_eq!(read(jpeg(8000, 4000)), Some("image/jpeg"));
        let cut = |mut bytes: Vec<u8>| {
            bytes.pop();
            bytes
        };
        let long = {
            let mut bytes = png(64, 64);
            let end = bytes.split_off(33);
            bytes.resize(MOST_PICTURE as usize, 0);
            bytes.extend(end);
            bytes
        };
        for bad in [
            Vec::new(),
            b"GIF89a".to_vec(),
            png(31, 32),
            png(32, 8193),
            png(8000, 8000),
            jpeg(0, 640),
            cut(png(64, 64)),
            cut(jpeg(64, 64)),
            b"\xff\xd8\xff\xd9".to_vec(),
            b"\xff\xd8\xff\xe0\0\0\xff\xd9".to_vec(),
            long,
        ] {
            assert_eq!(read(bad), None);
        }
    }

    #[test]
    fn each_wish_has_a_price_and_says_only_what_it_must() {
        let words = |maker: &str, colours| Wanted::Words {
            words: "An owl".to_owned(),
            maker: maker.to_owned(),
            colours,
        };
        assert_eq!(words("meshy-7.5", false).credits(), Some(20));
        assert_eq!(words("meshy-7.1", true).credits(), Some(30));
        assert_eq!(words("meshy-6-lite", false).credits(), Some(5));
        assert_eq!(words("meshy-6-lite", true).credits(), Some(15));
        assert_eq!(words("latest", false).credits(), None);
        assert_eq!(
            words("meshy-7.5", false).body(None, None).unwrap(),
            json!({
                "prompt": "An owl",
                "ai_model": "meshy-7.5",
                "should_texture": false,
                "target_formats": ["glb"],
                "moderation": true,
                "auto_size": true,
                "should_remesh": true,
                "target_polycount": 150_000,
            })
        );
        let picture = Wanted::Picture {
            file: 7,
            name: "me at home.png".to_owned(),
            maker: "meshy-6-lite".to_owned(),
            colours: true,
        };
        assert_eq!(picture.body(None, None), None);
        let file = Picture::read(png(32, 32)).unwrap();
        let body = picture.body(Some(&file), None).unwrap();
        let link = body["image_url"].as_str().unwrap();
        assert!(
            link.starts_with("data:image/png;base64,iVBORw0KGgo"),
            "{link}"
        );
        assert_eq!(body["texture_model"], "meshy-7");
        assert!(!body.to_string().contains("home"));

        let colours = Wanted::Colours {
            of: 3,
            words: "Blue".to_owned(),
        };
        assert_eq!(colours.credits(), Some(10));
        assert_eq!(colours.body(None, None), None);
        assert_eq!(
            colours.body(None, Some("abc")).unwrap(),
            json!({
                "input_task_id": "abc",
                "texture_prompt": "Blue",
                "texture_model": "meshy-7",
                "texture_resolution": "2k",
                "target_formats": ["glb"],
            })
        );
    }
}
