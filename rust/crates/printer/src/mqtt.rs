//! Just enough of MQTT 3.1.1 to listen to one topic. There's no way to publish anything, on purpose.

use std::io::{self, Read, Write};

/// Larger messages are left out. Nothing that a printer tells is this long.
const MOST: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    /// Whether the printer accepted the login. Otherwise the number says why not.
    Connected(u8),
    /// Whether it accepted the topic.
    Subscribed(bool),
    Message {
        topic: String,
        /// It's from before Studio connected, so nobody knows how old it is.
        retained: bool,
        body: Vec<u8>,
    },
    Pong,
    /// Something that a listener doesn't need.
    Other,
}

/// The answer to a login that says that the name or the code is wrong.
pub const WRONG_CODE: [u8; 2] = [4, 5];

fn text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend((text.len() as u16).to_be_bytes());
    bytes.extend(text.as_bytes());
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    let mut length = body.len();
    loop {
        let more = length >= 128;
        bytes.push((length % 128) as u8 | if more { 128 } else { 0 });
        length /= 128;
        if !more {
            break;
        }
    }
    bytes.extend(body);
    bytes
}

/// Logs in. `alive` is how many seconds may pass without a sign of life.
pub fn login(name: &str, user: &str, code: &str, alive: u16) -> Vec<u8> {
    let mut body = Vec::new();
    text(&mut body, "MQTT");
    // Version 3.1.1, a name and a password, and nothing that's left from last time.
    body.extend([4, 0xC2]);
    body.extend(alive.to_be_bytes());
    for part in [name, user, code] {
        text(&mut body, part);
    }
    packet(0x10, &body)
}

pub fn subscribe(topic: &str) -> Vec<u8> {
    let mut body = vec![0, 1];
    text(&mut body, topic);
    // Each message once at most.
    body.push(0);
    packet(0x82, &body)
}

pub const PING: [u8; 2] = [0xC0, 0];
pub const GOODBYE: [u8; 2] = [0xE0, 0];

/// Bytes that came in and aren't a whole packet yet.
#[derive(Default)]
pub struct Inbox(Vec<u8>);

fn odd() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Inbox {
    /// Reads what's there. `false` means that the other side hung up.
    pub fn fill(&mut self, from: &mut impl Read) -> io::Result<bool> {
        let mut part = [0; 16 * 1024];
        match from.read(&mut part) {
            Ok(0) => Ok(false),
            Ok(size) => {
                self.0.extend(&part[..size]);
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    /// The next whole packet.
    pub fn next(&mut self) -> io::Result<Option<Packet>> {
        let (mut length, mut header) = (0usize, 1);
        loop {
            let Some(byte) = self.0.get(header) else {
                return Ok(None);
            };
            length |= usize::from(byte & 127) << (7 * (header - 1));
            header += 1;
            if byte & 128 == 0 {
                break;
            }
            if header > 4 {
                return Err(odd());
            }
        }
        if length > MOST {
            return Err(odd());
        }
        if self.0.len() < header + length {
            return Ok(None);
        }
        let kind = self.0[0];
        let packet = read(kind, &self.0[header..header + length])?;
        self.0.drain(..header + length);
        Ok(Some(packet))
    }
}

fn read(kind: u8, body: &[u8]) -> io::Result<Packet> {
    Ok(match kind >> 4 {
        2 => match body {
            [_, code] => Packet::Connected(*code),
            _ => return Err(odd()),
        },
        9 => match body {
            [_, _, code] => Packet::Subscribed(*code < 128),
            _ => return Err(odd()),
        },
        3 => {
            let (length, rest) = body.split_first_chunk::<2>().ok_or_else(odd)?;
            let length = usize::from(u16::from_be_bytes(*length));
            let (topic, rest) = rest.split_at_checked(length).ok_or_else(odd)?;
            // Only the sort that needs no answer was asked for.
            if kind & 0b110 != 0 {
                return Err(odd());
            }
            Packet::Message {
                topic: String::from_utf8(topic.to_vec()).map_err(|_| odd())?,
                retained: kind & 1 == 1,
                body: rest.to_vec(),
            }
        }
        13 => Packet::Pong,
        _ => Packet::Other,
    })
}

pub fn send(to: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    to.write_all(bytes)?;
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_come_apart_however_they_arrive() {
        let mut message = vec![0, 5];
        message.extend(b"topicsome text");
        let long = [&[0, 1, b't'][..], &[7; 300]].concat();
        let stream = [
            &[0x20, 2, 0, 0][..],
            &[0x90, 3, 0, 1, 0],
            &packet(0x30, &message),
            &packet(0x31, &long),
            &[0xD0, 0],
        ]
        .concat();
        for step in [1, 3, 7, stream.len()] {
            let (mut inbox, mut found) = (Inbox::default(), Vec::new());
            for part in stream.chunks(step) {
                assert!(inbox.fill(&mut &*part).unwrap());
                while let Some(packet) = inbox.next().unwrap() {
                    found.push(packet);
                }
            }
            let message = |topic: &str, retained: bool, body: &[u8]| Packet::Message {
                topic: topic.to_owned(),
                retained,
                body: body.to_vec(),
            };
            let expected = [
                Packet::Connected(0),
                Packet::Subscribed(true),
                message("topic", false, b"some text"),
                message("t", true, &[7; 300]),
                Packet::Pong,
            ];
            assert_eq!(found, expected, "{step}");
        }
        assert!(!Inbox::default().fill(&mut &b""[..]).unwrap());
    }

    #[test]
    fn nonsense_ends_the_connection() {
        for bytes in [
            // Longer than anything a printer says, or than MQTT allows.
            &[0x30, 0xFF, 0xFF, 0xFF, 0x7F][..],
            &[0x30, 0xFF, 0xFF, 0xFF, 0xFF, 0x01],
            &[0x20, 1, 0],
            &[0x90, 2, 0, 1],
            // A topic that's longer than its packet, and one that isn't text.
            &[0x30, 3, 0, 9, b'x'],
            &[0x30, 3, 0, 1, 0xFF],
            // Asks for an answer, although that wasn't wanted.
            &[0x32, 5, 0, 1, b't', 0, 1],
        ] {
            let mut inbox = Inbox::default();
            inbox.fill(&mut &*bytes).unwrap();
            assert!(inbox.next().is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn logging_in_says_who_it_is() {
        let login = login("studio", "bblp", "12345678", 30);
        let expected =
            b"\x10\x22\x00\x04MQTT\x04\xC2\x00\x1E\x00\x06studio\x00\x04bblp\x00\x0812345678";
        assert_eq!(login, expected);
        assert_eq!(subscribe("a/b"), b"\x82\x08\x00\x01\x00\x03a/b\x00");
    }
}
