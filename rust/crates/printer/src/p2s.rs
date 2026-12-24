//! A Bambu Lab P2S in the user's own network. Studio only listens. Nothing in here can ask a printer
//! to do anything, and what it tells hasn't been checked with a real one yet.
//!
//! The connection is only made to a private address, and only to the one certificate that the user
//! confirmed. The access code isn't sent before that's certain.

use crate::{
    Clock,
    link::{Abilities, Answer, Change, Contact, Declined, Link, Picture, Receipt, Start, Trouble},
    mqtt::{self, Inbox, Packet},
    report,
};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme,
    StreamOwned,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
    version::{TLS12, TLS13},
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::hash_map::RandomState,
    fmt,
    hash::BuildHasher as _,
    io,
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs as _},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use studio_core::Secret;

const PORT: u16 = 8883;
const USER: &str = "bblp";
/// How long to wait for news each time.
const MOMENT: Duration = Duration::from_millis(40);
const REACH: Duration = Duration::from_secs(2);
/// For everything until the first report can come in.
const SETTLE: Duration = Duration::from_secs(8);
const PING: Duration = Duration::from_secs(10);
/// Without any sign of life for this long, the connection is gone.
const SILENCE: Duration = Duration::from_secs(30);

/// Whether an address is in a private network. Printers aren't anywhere else.
fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_private(),
        IpAddr::V6(address) => address.octets()[0] & 0xFE == 0xFC,
    }
}

/// Whether this can be where a printer is: a private address, or a name.
pub fn is_usable(host: &str) -> bool {
    if let Ok(address) = host.parse::<IpAddr>() {
        return is_private(address);
    }
    let parts: Vec<_> = host.strip_suffix('.').unwrap_or(host).split('.').collect();
    let good = |part: &&str| {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        (1..=63).contains(&part.len())
            && part.bytes().all(plain)
            && !part.starts_with('-')
            && !part.ends_with('-')
    };
    // Something like `192.168.1` is a mistake, not a name.
    let named = parts
        .last()
        .is_some_and(|part| part.bytes().any(|b| b.is_ascii_alphabetic()));
    host.len() <= 253 && parts.iter().all(good) && named
}

/// Every address that a name has must be private. Otherwise somebody else decides where this goes.
fn find(host: &str) -> Result<SocketAddr, Trouble> {
    if !is_usable(host) {
        return Err(Trouble::NotLocal);
    }
    let all = (host, PORT).to_socket_addrs();
    let all: Vec<_> = all.map_err(|_| Trouble::Unreachable)?.collect();
    if all.iter().any(|address| !is_private(address.ip())) {
        return Err(Trouble::NotLocal);
    }
    all.first().copied().ok_or(Trouble::Unreachable)
}

/// The fingerprint of a certificate, the way people write it down.
pub fn fingerprint(certificate: &[u8]) -> String {
    Sha256::digest(certificate)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A fingerprint as 64 small letters and digits. People also use capitals and colons.
pub fn clean_fingerprint(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| *c != ':' && !c.is_whitespace())
        .collect();
    let good = text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit());
    good.then(|| text.to_lowercase())
}

/// What a printer shows before anybody logs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    pub fingerprint: String,
    /// Who it says it's for. Printers put their serial number there.
    pub name: Option<String>,
}

/// Compares the certificate with the one that's wanted, and remembers what it saw.
struct Pinned {
    /// `None` refuses all of them, to only have a look.
    pin: Option<String>,
    seen: Mutex<Option<Vec<u8>>>,
    provider: Arc<CryptoProvider>,
}

impl fmt::Debug for Pinned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pinned")
    }
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        *seen = Some(certificate.to_vec());
        if self.pin.as_ref() == Some(&fingerprint(certificate)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, certificate, signed, known)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, certificate, signed, known)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

type Stream = StreamOwned<ClientConnection, TcpStream>;

/// Connects, and is only done once the certificate is the right one.
fn dial(address: SocketAddr, pinned: &Arc<Pinned>) -> Result<Stream, Trouble> {
    let lost = |_: io::Error| Trouble::Unreachable;
    let socket = TcpStream::connect_timeout(&address, REACH).map_err(lost)?;
    for limit in [TcpStream::set_read_timeout, TcpStream::set_write_timeout] {
        limit(&socket, Some(REACH)).map_err(lost)?;
    }
    let _ = socket.set_nodelay(true);
    let config = ClientConfig::builder_with_provider(pinned.provider.clone())
        .with_protocol_versions(&[&TLS13, &TLS12])
        .map_err(|_| Trouble::Odd)?
        .dangerous()
        .with_custom_certificate_verifier(pinned.clone())
        .with_no_client_auth();
    let name = ServerName::IpAddress(address.ip().into());
    let connection = ClientConnection::new(Arc::new(config), name).map_err(|_| Trouble::Odd)?;
    let mut stream = StreamOwned::new(connection, socket);
    let started = Instant::now();
    while stream.conn.is_handshaking() {
        if started.elapsed() > SETTLE {
            return Err(Trouble::Unreachable);
        }
        stream.conn.complete_io(&mut stream.sock).map_err(|error| {
            let why = error
                .get_ref()
                .and_then(|why| why.downcast_ref::<rustls::Error>());
            match why {
                Some(rustls::Error::InvalidCertificate(_)) => Trouble::Certificate,
                Some(_) => Trouble::Odd,
                None => Trouble::Unreachable,
            }
        })?;
    }
    Ok(stream)
}

fn pinned(pin: Option<String>) -> Arc<Pinned> {
    Arc::new(Pinned {
        pin,
        seen: Mutex::default(),
        provider: Arc::new(aws_lc_rs::default_provider()),
    })
}

/// Looks which certificate the printer at this address has. Nothing secret is sent. It's up to the
/// user whether that's their printer.
pub fn look_at_certificate(host: &str) -> Result<Certificate, Trouble> {
    look_at(find(host)?)
}

fn look_at(address: SocketAddr) -> Result<Certificate, Trouble> {
    let pinned = pinned(None);
    let failed = dial(address, &pinned).err().unwrap_or(Trouble::Odd);
    let seen = pinned.seen.lock().unwrap_or_else(PoisonError::into_inner);
    let seen = seen.as_ref().ok_or(failed)?;
    Ok(Certificate {
        fingerprint: fingerprint(seen),
        name: subject(seen),
    })
}

/// One piece of a certificate: its kind, what's in it, and what comes after it.
fn piece(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (kind, rest) = bytes.split_first()?;
    let (first, rest) = rest.split_first()?;
    let (length, rest) = if first & 128 == 0 {
        (usize::from(*first), rest)
    } else {
        let count = usize::from(first & 127);
        let (length, rest) = rest
            .split_at_checked(count)
            .filter(|_| (1..=3).contains(&count))?;
        let length = length
            .iter()
            .fold(0, |all, byte| all << 8 | usize::from(*byte));
        (length, rest)
    };
    let (inside, after) = rest.split_at_checked(length)?;
    Some((*kind, inside, after))
}

/// The common name of who a certificate is for.
fn subject(certificate: &[u8]) -> Option<String> {
    const COMMON_NAME: [u8; 3] = [0x55, 4, 3];
    let (_, certificate, _) = piece(certificate)?;
    let (_, mut rest, _) = piece(certificate)?;
    // The version is optional. After that: number, algorithm, issuer, dates, and then the subject.
    if piece(rest)?.0 == 0xA0 {
        rest = piece(rest)?.2;
    }
    for _ in 0..4 {
        rest = piece(rest)?.2;
    }
    let (_, mut parts, _) = piece(rest)?;
    while !parts.is_empty() {
        let (_, set, after) = piece(parts)?;
        let (_, pair, _) = piece(set)?;
        let (_, kind, value) = piece(pair)?;
        if kind == COMMON_NAME {
            let text = String::from_utf8(piece(value)?.1.to_vec()).ok()?;
            let text: String = text.chars().filter(|c| !c.is_control()).take(64).collect();
            return Some(text).filter(|text| !text.is_empty());
        }
        parts = after;
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    LoggingIn,
    Subscribing,
    Listening,
}

struct Session {
    stream: Stream,
    inbox: Inbox,
    stage: Stage,
    since: Instant,
    heard: Instant,
    pinged: Instant,
}

/// Reads the access code from where it's kept.
pub type Code = Box<dyn Fn() -> Option<Secret> + Send>;

pub struct P2s {
    host: String,
    serial: String,
    pin: String,
    code: Code,
    clock: Clock,
    session: Option<Box<Session>>,
    contact: Contact,
    firmware: Option<String>,
    /// Not before this, and how much longer to wait next time.
    again: Instant,
    delay: Duration,
    /// The tests have a printer on this computer.
    #[cfg(test)]
    at: Option<SocketAddr>,
}

impl P2s {
    pub fn new(host: &str, serial: &str, pin: &str, code: Code, clock: Clock) -> Self {
        Self {
            host: host.to_owned(),
            serial: serial.to_owned(),
            pin: pin.to_owned(),
            code,
            clock,
            session: None,
            contact: Contact::Connecting,
            firmware: None,
            again: Instant::now(),
            delay: Duration::from_secs(1),
            #[cfg(test)]
            at: None,
        }
    }

    fn address(&self) -> Result<SocketAddr, Trouble> {
        #[cfg(test)]
        if let Some(at) = self.at {
            return Ok(at);
        }
        find(&self.host)
    }

    fn connect(&self) -> Result<Session, Trouble> {
        let mut stream = dial(self.address()?, &pinned(Some(self.pin.clone())))?;
        // Only now it's certain who gets this.
        let code = (self.code)().ok_or(Trouble::Secret)?;
        let name = format!("studio-{:016x}", RandomState::new().hash_one(0u8));
        let login = mqtt::login(&name, USER, code.reveal(), 30);
        let lost = |_: io::Error| Trouble::Unreachable;
        mqtt::send(&mut stream, &login).map_err(lost)?;
        stream.sock.set_read_timeout(Some(MOMENT)).map_err(lost)?;
        let now = Instant::now();
        Ok(Session {
            stream,
            inbox: Inbox::default(),
            stage: Stage::LoggingIn,
            since: now,
            heard: now,
            pinged: now,
        })
    }

    fn topic(&self) -> String {
        format!("device/{}/report", self.serial)
    }

    fn go_on(&mut self, session: &mut Session) -> Result<(), Trouble> {
        let lost = |error: io::Error| match error.kind() {
            io::ErrorKind::InvalidData => Trouble::Odd,
            _ => Trouble::Unreachable,
        };
        if !session.inbox.fill(&mut session.stream).map_err(lost)? {
            return Err(Trouble::Unreachable);
        }
        while let Some(packet) = session.inbox.next().map_err(lost)? {
            session.heard = Instant::now();
            match (session.stage, packet) {
                (Stage::LoggingIn, Packet::Connected(0)) => {
                    let subscribe = mqtt::subscribe(&self.topic());
                    mqtt::send(&mut session.stream, &subscribe).map_err(lost)?;
                    session.stage = Stage::Subscribing;
                }
                (Stage::LoggingIn, Packet::Connected(why)) => {
                    return Err(if mqtt::WRONG_CODE.contains(&why) {
                        Trouble::AccessCode
                    } else {
                        Trouble::Odd
                    });
                }
                (Stage::Subscribing, Packet::Subscribed(true)) => {
                    session.stage = Stage::Listening;
                    self.delay = Duration::from_secs(1);
                }
                (Stage::Subscribing, Packet::Subscribed(false)) => return Err(Trouble::Odd),
                (
                    Stage::Listening,
                    Packet::Message {
                        topic,
                        retained: false,
                        body,
                    },
                ) if topic == self.topic() => {
                    self.take(&body);
                }
                _ => {}
            }
        }
        let now = Instant::now();
        if session.stage != Stage::Listening && now - session.since > SETTLE
            || now - session.heard > SILENCE
        {
            return Err(Trouble::Unreachable);
        }
        if now - session.pinged > PING {
            session.pinged = now;
            mqtt::send(&mut session.stream, &mqtt::PING).map_err(lost)?;
        }
        Ok(())
    }

    fn take(&mut self, body: &[u8]) {
        let before = self.firmware.clone();
        let look = report::read(body, &self.serial, (self.clock)(), &mut self.firmware);
        if let Some(look) = look {
            self.contact = Contact::Ready(Box::new(look));
        } else if self.firmware != before {
            // It may do other things with another firmware. Wait what it says next.
            self.contact = Contact::Connecting;
        }
    }

    fn lose(&mut self, trouble: Trouble) {
        self.session = None;
        self.firmware = None;
        let refused = matches!(
            trouble,
            Trouble::Certificate | Trouble::AccessCode | Trouble::Secret | Trouble::NotLocal
        );
        // Trying a wrong code over and over could lock somebody out.
        let delay = if refused {
            Duration::from_secs(60)
        } else {
            self.delay
        };
        self.contact = if refused {
            Contact::Refused(trouble)
        } else {
            Contact::Lost(trouble)
        };
        self.again = Instant::now() + delay;
        self.delay = (self.delay * 2).min(Duration::from_secs(30));
    }
}

impl Link for P2s {
    fn listen(&mut self) {
        let done = match self.session.take() {
            Some(mut session) => self.go_on(&mut session).map(|()| session),
            None if Instant::now() < self.again => {
                thread::sleep(MOMENT);
                return;
            }
            None => self.connect().map(Box::new),
        };
        match done {
            Ok(session) => self.session = Some(session),
            Err(trouble) => self.lose(trouble),
        }
    }

    fn contact(&mut self) -> Contact {
        self.contact.clone()
    }

    /// None. Somebody has to check them with a real printer first.
    fn abilities(&self, _: &Contact) -> Abilities {
        Abilities::default()
    }

    fn send_file(&mut self, _: &[u8], _: &str) -> Result<Receipt, Declined> {
        Err(Declined)
    }

    fn start(&mut self, _: &Start) -> Result<Answer, Declined> {
        Err(Declined)
    }

    fn change(&mut self, _: &Change) -> Result<Answer, Declined> {
        Err(Declined)
    }

    fn picture(&mut self) -> Option<Picture> {
        None
    }
}

impl Drop for P2s {
    fn drop(&mut self) {
        if let Some(session) = &mut self.session {
            let _ = mqtt::send(&mut session.stream, &mqtt::GOODBYE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Doing;
    use rustls::{ServerConfig, ServerConnection, pki_types::PrivateKeyDer};
    use std::{
        io::{Read as _, Write as _},
        net::TcpListener,
        sync::mpsc::{Receiver, channel},
        thread::JoinHandle,
    };

    /// For a printer called SERIAL-1, by an organization called Somebody.
    const CERTIFICATE: &[u8] = include_bytes!("../tests/data/made-up-printer.cert.der");
    const KEY: &[u8] = include_bytes!("../tests/data/made-up-printer.key.der");
    const STATUS: &str = r#"{"print": {"command": "push_status", "gcode_state": "RUNNING"}}"#;

    /// A printer on this computer. It says what a test wants, and keeps everything it was sent.
    struct Printer {
        address: SocketAddr,
        certificate: Vec<u8>,
        heard: Receiver<Vec<u8>>,
        thread: Option<JoinHandle<()>>,
    }

    /// What it sends back after each of the listener's messages.
    fn printer(answers: Vec<Vec<u8>>) -> Printer {
        let certificate = CERTIFICATE.to_vec();
        let chain = vec![CertificateDer::from(certificate.clone())];
        let key = PrivateKeyDer::try_from(KEY.to_vec()).unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (tell, heard) = channel();
        let thread = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let connection = ServerConnection::new(config).unwrap();
            let mut stream = StreamOwned::new(connection, socket);
            let mut answers = answers.into_iter();
            let mut part = [0; 4096];
            while let Ok(size @ 1..) = stream.read(&mut part) {
                tell.send(part[..size].to_vec()).unwrap();
                let Some(answer) = answers.next() else {
                    continue;
                };
                if answer.is_empty() || stream.write_all(&answer).is_err() {
                    break;
                }
                stream.flush().unwrap();
            }
        });
        Printer {
            address,
            certificate,
            heard,
            thread: Some(thread),
        }
    }

    fn message(topic: &str, body: &str, kind: u8) -> Vec<u8> {
        let mut bytes = (topic.len() as u16).to_be_bytes().to_vec();
        bytes.extend(topic.as_bytes());
        bytes.extend(body.as_bytes());
        let mut packet = vec![kind];
        packet.push((bytes.len() % 128) as u8 | if bytes.len() > 127 { 128 } else { 0 });
        if bytes.len() > 127 {
            packet.push((bytes.len() / 128) as u8);
        }
        [packet, bytes].concat()
    }

    fn link(printer: &Printer, pin: String) -> P2s {
        let code: Code = Box::new(|| Some(Secret::new("12345678".to_owned())));
        let mut link = P2s::new("192.168.1.5", "S1", &pin, code, Arc::new(|| 1000.0));
        link.at = Some(printer.address);
        link
    }

    fn listen_until(link: &mut P2s, done: impl Fn(&Contact) -> bool) -> Contact {
        let started = Instant::now();
        loop {
            link.listen();
            let contact = link.contact();
            if done(&contact) || started.elapsed() > Duration::from_secs(10) {
                return contact;
            }
        }
    }

    const ACCEPTED: [u8; 4] = [0x20, 2, 0, 0];
    const SUBSCRIBED: [u8; 5] = [0x90, 3, 0, 1, 0];

    #[test]
    fn it_listens_and_says_nothing_but_who_it_is() {
        let topic = "device/S1/report";
        let news = [
            &SUBSCRIBED[..],
            // From before, from somebody else, and nonsense. None of it counts.
            &message(
                topic,
                r#"{"print": {"command": "push_status", "gcode_state": "IDLE"}}"#,
                0x31,
            ),
            &message(
                "device/S2/report",
                r#"{"print": {"command": "push_status"}}"#,
                0x30,
            ),
            &message(topic, "nonsense", 0x30),
            &message(topic, STATUS, 0x30),
        ];
        let mut printer = printer(vec![ACCEPTED.to_vec(), news.concat()]);
        let mut link = link(&printer, fingerprint(&printer.certificate));
        let contact = listen_until(&mut link, |contact| *contact != Contact::Connecting);
        let Contact::Ready(look) = contact else {
            panic!("{contact:?}")
        };
        assert_eq!(
            (look.doing, look.at, &look.serial[..]),
            (Some(Doing::Printing), 1000.0, "S1")
        );
        assert_eq!(link.abilities(&link.contact), Abilities::default());
        drop(link);
        printer.thread.take().unwrap().join().unwrap();
        let heard: Vec<u8> = printer.heard.iter().flatten().collect();
        // A login, one topic, and goodbye. Publishing would start with a 3.
        let mut expected = heard[..heard.len()].to_vec();
        assert_eq!(expected.remove(0), 0x10);
        let subscribe = mqtt::subscribe(topic);
        let place = heard
            .windows(subscribe.len())
            .position(|part| part == subscribe);
        let place = place.unwrap();
        assert_eq!(heard[place + subscribe.len()..], mqtt::GOODBYE);
        let login = &heard[..place];
        assert!(login.windows(8).any(|part| part == b"12345678"));
        assert_eq!(login.len(), usize::from(login[1]) + 2);
    }

    #[test]
    fn the_code_only_goes_to_the_certificate_that_was_confirmed() {
        let mut printer = printer(vec![ACCEPTED.to_vec()]);
        let mut link = link(&printer, "0".repeat(64));
        let contact = listen_until(&mut link, |contact| *contact != Contact::Connecting);
        assert_eq!(contact, Contact::Refused(Trouble::Certificate));
        // It doesn't try again at once.
        link.listen();
        assert!(link.session.is_none());
        printer.thread.take().unwrap().join().unwrap();
        assert_eq!(printer.heard.iter().flatten().count(), 0);
    }

    #[test]
    fn a_look_at_the_certificate_gives_nothing_away() {
        let mut printer = printer(vec![ACCEPTED.to_vec()]);
        let seen = look_at(printer.address).unwrap();
        assert_eq!(seen.fingerprint, fingerprint(&printer.certificate));
        assert_eq!(seen.name.as_deref(), Some("SERIAL-1"));
        printer.thread.take().unwrap().join().unwrap();
        assert_eq!(printer.heard.iter().flatten().count(), 0);
    }

    #[test]
    fn what_goes_wrong_is_told_apart() {
        let after = |answers: Vec<Vec<u8>>| {
            let printer = printer(answers);
            let mut link = link(&printer, fingerprint(&printer.certificate));
            listen_until(&mut link, |contact| *contact != Contact::Connecting)
        };
        for code in mqtt::WRONG_CODE {
            let refused = after(vec![vec![0x20, 2, 0, code]]);
            assert_eq!(refused, Contact::Refused(Trouble::AccessCode));
        }
        let lost = |answers| match after(answers) {
            Contact::Lost(trouble) => trouble,
            other => panic!("{other:?}"),
        };
        assert_eq!(lost(vec![vec![0x20, 2, 0, 3]]), Trouble::Odd);
        assert_eq!(
            lost(vec![ACCEPTED.to_vec(), vec![0x90, 3, 0, 1, 128]]),
            Trouble::Odd
        );
        // It hangs up.
        assert_eq!(
            lost(vec![ACCEPTED.to_vec(), Vec::new()]),
            Trouble::Unreachable
        );
        // Nobody is there, or something that doesn't speak this language.
        let nobody = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        assert_eq!(look_at(nobody), Err(Trouble::Unreachable));
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = other.local_addr().unwrap();
        let thread = thread::spawn(move || {
            let (mut socket, _) = other.accept().unwrap();
            let mut part = [0; 4096];
            let _ = socket.read(&mut part).unwrap();
            let answer = b"HTTP/1.1 400 Bad Request\r\n\r\n";
            socket.write_all(answer).unwrap();
            // Until the other side has had enough.
            while let Ok(1..) = socket.read(&mut part) {}
        });
        assert_eq!(look_at(address), Err(Trouble::Odd));
        thread.join().unwrap();
    }

    #[test]
    fn only_private_addresses_are_used() {
        for good in [
            "192.168.1.20",
            "10.0.0.7",
            "172.31.255.1",
            "fd12::1",
            "printer.local",
            "p2s",
        ] {
            assert!(is_usable(good), "{good}");
        }
        for bad in [
            "8.8.8.8",
            "127.0.0.1",
            "169.254.1.1",
            "172.32.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1%3",
            "2001:db8::1",
            "192.168.1",
            "a b",
            "",
            "-x.local",
            "http://192.168.1.2",
            "192.168.1.2:80",
        ] {
            assert!(!is_usable(bad), "{bad}");
        }
        // This name always means this computer, so it's not a printer.
        assert_eq!(find("localhost"), Err(Trouble::NotLocal));
        assert_eq!(find("192.168.1.20").unwrap().port(), PORT);
    }

    #[test]
    fn fingerprints_can_be_written_in_several_ways() {
        let plain = "ab".repeat(32);
        let colons = vec!["AB"; 32].join(":");
        assert_eq!(clean_fingerprint(&colons), Some(plain.clone()));
        assert_eq!(clean_fingerprint(&format!(" {plain}\n")), Some(plain));
        for bad in ["", "abcd", &"zz".repeat(32), &"ab".repeat(33)] {
            assert_eq!(clean_fingerprint(bad), None);
        }
        for bad in [
            &b""[..],
            b"\x30\x84\xff\xff\xff\xff",
            b"\x30\x03\x30\x01\x00",
            &[0x30; 40],
        ] {
            assert_eq!(subject(bad), None);
        }
    }
}
