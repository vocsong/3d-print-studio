//! Links, read strictly. Anything that two programs could understand differently is refused.

/// A link to a page or a service on the public web, without a user name or a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// In small letters.
    pub host: String,
    /// Starts with a slash. Everything up to a `#`, with the question.
    pub path: String,
    pub secure: bool,
}

const MOST: usize = 8192;

/// Whether this is a name on the public web, and not a number or something like `localhost`.
fn is_host(host: &str) -> bool {
    let part = |part: &str| {
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        (1..=63).contains(&part.len())
            && part.bytes().all(plain)
            && !part.starts_with('-')
            && !part.ends_with('-')
    };
    let mut parts = host.split('.');
    let last = parts.clone().next_back();
    let named = last.is_some_and(|last| last.starts_with(|c: char| c.is_ascii_lowercase()));
    host.len() <= 253 && host.contains('.') && named && parts.all(part)
}

impl Link {
    pub fn read(text: &str) -> Option<Self> {
        let plain = |b: u8| (33..127).contains(&b) && b != b'\\';
        if text.len() > MOST || !text.bytes().all(plain) {
            return None;
        }
        let (scheme, rest) = text.split_once("://")?;
        let secure = match &scheme.to_ascii_lowercase()[..] {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, rest) = rest.split_at(end);
        let host = host.to_ascii_lowercase();
        let path = rest.split('#').next().unwrap_or_default();
        let path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        is_host(&host).then_some(Self { host, path, secure })
    }

    /// The path without the question.
    pub fn page(&self) -> &str {
        self.path.split('?').next().unwrap_or_default()
    }

    /// Where a service says it moved to.
    pub fn moved(&self, to: &str) -> Option<Self> {
        if to.contains("://") {
            return Self::read(to);
        }
        // Only a whole path. Anything else depends on where one was.
        let whole = to.starts_with('/') && !to.starts_with("//");
        let scheme = if self.secure { "https" } else { "http" };
        whole.then(|| Self::read(&format!("{scheme}://{}{to}", self.host)))?
    }
}

/// Writes text so that it can be part of a link.
pub fn escaped(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The other way around. `None` if that isn't text.
pub fn unescaped(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
            let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
            out.push((high * 16 + low) as u8);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_links_are_read() {
        let read = |text: &str| Link::read(text).map(|link| (link.host, link.path, link.secure));
        let link =
            |host: &str, path: &str, secure| Some((host.to_owned(), path.to_owned(), secure));
        assert_eq!(
            read("https://a.example/b?c=d#e"),
            link("a.example", "/b?c=d", true)
        );
        assert_eq!(read("HTTP://A.Example"), link("a.example", "/", false));
        assert_eq!(
            read("https://a.example?q=1"),
            link("a.example", "/?q=1", true)
        );
        for bad in [
            "",
            "a.example/b",
            "ftp://a.example/",
            "https:/a.example/",
            "https://",
            "https://localhost/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://0x7f.1/",
            "https://a.example:443/",
            "https://user@a.example/",
            "https://a.example\\@b.example/",
            "https://a.example/b c",
            "https://a.example/\n",
            "https://ä.example/",
            "https://a..example/",
            "https://-a.example/",
            "https://a.example./",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
        assert_eq!(
            read(&format!("https://a.example/{}", "x".repeat(MOST))),
            None
        );
    }

    #[test]
    fn a_new_place_is_a_whole_path_or_a_whole_link() {
        let link = Link::read("https://a.example/b/c?d").unwrap();
        let moved = |to: &str| link.moved(to).map(|to| (to.host, to.path));
        let to = |host: &str, path: &str| Some((host.to_owned(), path.to_owned()));
        assert_eq!(moved("/e?f"), to("a.example", "/e?f"));
        assert_eq!(moved("https://b.example/g"), to("b.example", "/g"));
        for bad in ["g", "../g", "//b.example/g", "?h", "", "/a b"] {
            assert_eq!(moved(bad), None, "{bad}");
        }
    }

    #[test]
    fn text_can_be_part_of_a_link() {
        let text = "a b/ä?&=%~";
        assert_eq!(escaped(text), "a%20b%2F%C3%A4%3F%26%3D%25~");
        assert_eq!(unescaped(&escaped(text)).as_deref(), Some(text));
        for bad in ["%", "%4", "%zz", "%ff"] {
            assert_eq!(unescaped(bad), None);
        }
    }
}
