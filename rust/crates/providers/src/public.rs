//! The real web. It only goes to public addresses over an encrypted connection, asks once, and has
//! an end: each question has a time and a size that it can't exceed.

use crate::{
    link::{Link, escaped},
    web::{Key, Problem, Request, Web, Why},
};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
    crypto::aws_lc_rs,
    pki_types::ServerName,
    version::{TLS12, TLS13},
};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs as _},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::channel,
    },
    thread,
    time::{Duration, Instant},
};
use studio_core::Secret;

const PORT: u16 = 443;
const NAME: &str = "Vocs3DStudio/1";
/// At once, over all services.
const MOST_QUESTIONS: usize = 16;
const MOST_HEAD: usize = 64 * 1024;
const FIND: Duration = Duration::from_secs(3);
const REACH: Duration = Duration::from_millis(2500);
const MOST_ADDRESSES: usize = 6;

/// Whether an address is on the public web, and not in somebody's own network or meant for
/// something special.
fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [a, b, c, _] = address.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224.., ..)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 168, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(address) => {
            let [a, b, ..] = address.segments();
            // Tunnels to older addresses could lead anywhere, and some are only for examples.
            let special = a == 0x2002
                || a == 0x2001 && (b < 0x200 || b == 0xDB8)
                || a == 0x3FFF && b < 0x1000;
            a & 0xE000 == 0x2000 && !special
        }
    }
}

/// One of a limited number of places.
struct Turn<'a>(&'a AtomicUsize);

impl<'a> Turn<'a> {
    fn take(count: &'a AtomicUsize, most: usize) -> Result<Self, Problem> {
        let more = |now: usize| (now < most).then_some(now + 1);
        let taken = count.try_update(Ordering::AcqRel, Ordering::Acquire, more);
        taken.map(|_| Self(count)).map_err(|_| Why::Busy.into())
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

static ASKING: AtomicUsize = AtomicUsize::new(0);
/// Looking up a name can't be stopped, so these can outlive their question.
static FINDING: AtomicUsize = AtomicUsize::new(0);

fn left(until: Instant) -> io::Result<Duration> {
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(left)
    }
}

/// Every address of a name has to be public. Otherwise somebody else decides where this goes.
fn check(addresses: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, Problem> {
    if addresses.is_empty() {
        return Err(Why::Name.into());
    }
    if addresses.iter().any(|address| !is_public(address.ip())) {
        return Err(Why::Address.into());
    }
    let mut different: Vec<SocketAddr> = Vec::new();
    for address in addresses {
        if different.len() < MOST_ADDRESSES && !different.contains(&address) {
            different.push(address);
        }
    }
    Ok(different)
}

fn find(host: &str, until: Instant) -> Result<Vec<SocketAddr>, Problem> {
    let turn = Turn::take(&FINDING, MOST_QUESTIONS)?;
    let (tell, told) = channel();
    // The dot at the end keeps the system from trying the name in the user's own network.
    let name = format!("{host}.");
    thread::spawn(move || {
        let _turn = turn;
        let found = (&name[..], PORT).to_socket_addrs();
        let _ = tell.send(found.map(Iterator::collect).unwrap_or_default());
    });
    let within = left(until).map_err(|_| Why::Late)?.min(FIND);
    let found: Vec<SocketAddr> = told.recv_timeout(within).map_err(|_| Why::Name)?;
    check(found)
}

/// A connection on which nothing takes longer than it may.
struct Timed {
    socket: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(left(self.until)?))?;
        self.socket.read(into)
    }
}

impl Write for Timed {
    fn write(&mut self, from: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(left(self.until)?))?;
        self.socket.write(from)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

type Stream = StreamOwned<ClientConnection, Timed>;

fn lost(error: &io::Error) -> Problem {
    let why = match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Why::Late,
        io::ErrorKind::UnexpectedEof => Why::Broken,
        _ => match error.get_ref().and_then(|e| e.downcast_ref()) {
            Some(rustls::Error::InvalidCertificate(_)) => Why::Certificate,
            _ => Why::Network,
        },
    };
    why.into()
}

/// The head of an answer.
struct Head {
    status: u16,
    /// Where it was sent on to.
    moved: Option<String>,
    wait: Option<u32>,
    length: Length,
    encoded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    Known(u64),
    Chunks,
    /// It ends when the other side hangs up.
    Open,
}

fn read_head(bytes: &[u8]) -> Result<Option<(Head, usize)>, Problem> {
    let mut headers = [httparse::EMPTY_HEADER; 100];
    let mut response = httparse::Response::new(&mut headers);
    let odd = || Problem::from(Why::Broken);
    let size = match response.parse(bytes).map_err(|_| odd())? {
        httparse::Status::Complete(size) => size,
        httparse::Status::Partial => return Ok(None),
    };
    let mut head = Head {
        status: response.code.ok_or_else(odd)?,
        moved: None,
        wait: None,
        length: Length::Open,
        encoded: false,
    };
    for header in &*response.headers {
        let value = str::from_utf8(header.value).unwrap_or_default().trim();
        match &header.name.to_ascii_lowercase()[..] {
            "location" => head.moved = Some(value.to_owned()),
            "retry-after" => {
                let seconds = value.parse::<u64>().ok();
                head.wait = seconds.map(|seconds| seconds.min(3600) as u32);
            }
            "content-encoding" => head.encoded |= !value.eq_ignore_ascii_case("identity"),
            "content-length" => {
                let plain = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
                let length = value.parse().ok().filter(|_| plain).ok_or_else(odd)?;
                // Two of them that differ, or one next to chunks, could mean anything.
                if ![Length::Open, Length::Known(length)].contains(&head.length) {
                    return Err(odd());
                }
                head.length = Length::Known(length);
            }
            "transfer-encoding" => {
                if head.length != Length::Open || !value.eq_ignore_ascii_case("chunked") {
                    return Err(odd());
                }
                head.length = Length::Chunks;
            }
            _ => {}
        }
    }
    Ok(Some((head, size)))
}

/// What came in and hasn't been used yet.
struct Inbox<'a> {
    stream: &'a mut dyn Read,
    bytes: Vec<u8>,
}

impl Inbox<'_> {
    /// `false` at the end.
    fn more(&mut self) -> Result<bool, Problem> {
        let mut part = [0; 32 * 1024];
        let size = loop {
            match self.stream.read(&mut part) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                read => break read.map_err(|error| lost(&error))?,
            }
        };
        self.bytes.extend(&part[..size]);
        Ok(size > 0)
    }

    fn head(&mut self) -> Result<Head, Problem> {
        loop {
            if let Some((head, size)) = read_head(&self.bytes)? {
                self.bytes.drain(..size);
                // Some services first say that they're working on it.
                if (100..200).contains(&head.status) {
                    continue;
                }
                return Ok(head);
            }
            if self.bytes.len() > MOST_HEAD || !self.more()? {
                return Err(Why::Broken.into());
            }
        }
    }

    /// Up to the end of a line.
    fn line(&mut self) -> Result<String, Problem> {
        loop {
            if let Some(end) = self.bytes.windows(2).position(|two| two == b"\r\n") {
                let line: Vec<u8> = self.bytes.drain(..end + 2).take(end).collect();
                return String::from_utf8(line).map_err(|_| Why::Broken.into());
            }
            if self.bytes.len() > 1024 || !self.more()? {
                return Err(Why::Broken.into());
            }
        }
    }

    /// Hands on exactly this much.
    fn pass(&mut self, mut size: u64, into: &mut Sink<'_>) -> Result<(), Problem> {
        while size > 0 {
            if self.bytes.is_empty() && !self.more()? {
                return Err(Why::Broken.into());
            }
            let some = self
                .bytes
                .len()
                .min(usize::try_from(size).unwrap_or(usize::MAX));
            into.take(&self.bytes[..some])?;
            self.bytes.drain(..some);
            size -= some as u64;
        }
        Ok(())
    }

    fn body(&mut self, length: Length, into: &mut Sink<'_>) -> Result<(), Problem> {
        match length {
            Length::Known(length) if length > into.most => Err(Why::TooLong.into()),
            Length::Known(length) => self.pass(length, into),
            Length::Open => loop {
                into.take(&self.bytes)?;
                self.bytes.clear();
                if !self.more()? {
                    return Ok(());
                }
            },
            Length::Chunks => loop {
                let line = self.line()?;
                let size = line.split(';').next().unwrap_or_default().trim();
                let plain =
                    (1..=8).contains(&size.len()) && size.bytes().all(|b| b.is_ascii_hexdigit());
                let size = u64::from_str_radix(size, 16).ok().filter(|_| plain);
                let size = size.ok_or(Why::Broken)?;
                if size == 0 {
                    // Nothing after this matters, but it has to end.
                    while !self.line()?.is_empty() {}
                    return Ok(());
                }
                self.pass(size, into)?;
                if !self.line()?.is_empty() {
                    return Err(Why::Broken.into());
                }
            },
        }
    }
}

struct Sink<'a> {
    into: &'a mut dyn Write,
    most: u64,
    taken: u64,
}

impl Sink<'_> {
    fn take(&mut self, bytes: &[u8]) -> Result<(), Problem> {
        self.taken += bytes.len() as u64;
        if self.taken > self.most {
            return Err(Why::TooLong.into());
        }
        self.into.write_all(bytes).map_err(|_| Why::Broken.into())
    }
}

pub struct PublicWeb {
    config: Arc<ClientConfig>,
    /// The tests have a service on this computer.
    #[cfg(test)]
    at: Option<SocketAddr>,
}

impl Default for PublicWeb {
    fn default() -> Self {
        Self::new()
    }
}

impl PublicWeb {
    pub fn new() -> Self {
        let roots = webpki_roots::TLS_SERVER_ROOTS.iter().cloned();
        Self::with_roots(roots.collect())
    }

    fn with_roots(roots: RootCertStore) -> Self {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13, &TLS12])
            .expect("both versions are built in")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self {
            config: Arc::new(config),
            #[cfg(test)]
            at: None,
        }
    }

    fn addresses(&self, host: &str, until: Instant) -> Result<Vec<SocketAddr>, Problem> {
        #[cfg(test)]
        if let Some(at) = self.at {
            return Ok(vec![at]);
        }
        find(host, until)
    }

    fn connect(&self, host: &str, until: Instant) -> Result<Stream, Problem> {
        let addresses = self.addresses(host, until)?;
        let name = ServerName::try_from(host.to_owned()).map_err(|_| Why::Link)?;
        let mut why = Problem::from(Why::Network);
        for address in addresses {
            let within = left(until).map_err(|error| lost(&error))?.min(REACH);
            let socket = match TcpStream::connect_timeout(&address, within) {
                Ok(socket) => socket,
                Err(error) => {
                    why = lost(&error);
                    continue;
                }
            };
            let _ = socket.set_nodelay(true);
            let connection = ClientConnection::new(self.config.clone(), name);
            let connection = connection.map_err(|_| Why::Network)?;
            let mut stream = StreamOwned::new(connection, Timed { socket, until });
            // Before anything is sent, it has to be sure who's there.
            while stream.conn.is_handshaking() {
                let done = stream.conn.complete_io(&mut stream.sock);
                done.map_err(|error| lost(&error))?;
            }
            return Ok(stream);
        }
        Err(why)
    }

    fn ask_there(
        &self,
        link: &Link,
        request: &Request<'_>,
        until: Instant,
        into: &mut dyn Write,
    ) -> Result<Outcome, Problem> {
        let head = write_head(link, request);
        let ready = head.and_then(|head| Ok((head, self.connect(&link.host, until)?)));
        let (head, mut stream) = ready.map_err(|problem| Problem {
            unsent: true,
            ..problem
        })?;
        let send = stream.write_all(&head).and_then(|()| stream.flush());
        send.map_err(|error| lost(&error))?;
        let mut inbox = Inbox {
            stream: &mut stream,
            bytes: Vec::new(),
        };
        let head = inbox.head()?;
        let problem = |why: Why| Problem {
            why,
            status: Some(head.status),
            wait: head.wait,
            unsent: false,
        };
        match head.status {
            200..=299 if head.status == 206 || head.encoded => Err(problem(Why::Broken)),
            200..=299 => {
                let mut sink = Sink {
                    into,
                    most: request.most,
                    taken: 0,
                };
                let done = inbox.body(head.length, &mut sink);
                done.map_err(|wrong| problem(wrong.why))?;
                Ok(Outcome::Done(head.wait))
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = head.moved.as_deref().and_then(|to| link.moved(to));
                to.map(Outcome::Moved).ok_or_else(|| problem(Why::Moved))
            }
            401 => Err(problem(Why::Key)),
            402 => Err(problem(Why::Payment)),
            403 => Err(problem(Why::Denied)),
            404 | 410 => Err(problem(Why::Missing)),
            429 => Err(problem(Why::TooMany)),
            500.. => Err(problem(Why::Down)),
            _ => Err(problem(Why::Refused)),
        }
    }
}

enum Outcome {
    Done(Option<u32>),
    Moved(Link),
}

fn write_head(link: &Link, request: &Request<'_>) -> Result<Vec<u8>, Problem> {
    let plain = |text: &str| !text.is_empty() && text.bytes().all(|b| (33..127).contains(&b));
    let secret = |secret: &Secret| {
        let good = plain(secret.reveal());
        good.then(|| secret.reveal().to_owned()).ok_or(Why::Key)
    };
    let mut path = link.path.clone();
    let mut headers = vec![
        ("Host", link.host.clone()),
        ("User-Agent", NAME.to_owned()),
        ("Accept", "application/json, */*;q=0.5".to_owned()),
        ("Accept-Encoding", "identity".to_owned()),
        ("Connection", "close".to_owned()),
    ];
    match request.key {
        None => {}
        Some(Key::Bearer(key)) => {
            headers.push(("Authorization", format!("Bearer {}", secret(key)?)));
        }
        Some(Key::Header(name, key)) => headers.push((name, secret(key)?)),
        Some(Key::Question(name, key)) => {
            let sign = if path.contains('?') { '&' } else { '?' };
            path = format!("{path}{sign}{}={}", escaped(name), escaped(&secret(key)?));
        }
    }
    let body = request.body.map(ToString::to_string).unwrap_or_default();
    if request.body.is_some() {
        headers.push(("Content-Type", "application/json".to_owned()));
        headers.push(("Content-Length", body.len().to_string()));
    }
    let method = if request.body.is_some() {
        "POST"
    } else {
        "GET"
    };
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head.push_str(&body);
    Ok(head.into_bytes())
}

impl Web for PublicWeb {
    fn ask(&self, request: &Request<'_>, into: &mut dyn Write) -> Result<Option<u32>, Problem> {
        let _turn = Turn::take(&ASKING, MOST_QUESTIONS)?;
        let until = Instant::now() + request.within;
        let allowed = |link: &Link| link.secure && request.hosts.contains(&&link.host[..]);
        let mut link = Link::read(request.url).filter(allowed).ok_or(Why::Link)?;
        // A key or a question only goes to the place it's meant for.
        let simple = request.key.is_none() && request.body.is_none();
        for _ in 0..=if simple { request.moves } else { 0 } {
            match self.ask_there(&link, request, until, into)? {
                Outcome::Done(wait) => return Ok(wait),
                Outcome::Moved(to) => link = Some(to).filter(allowed).ok_or(Why::Moved)?,
            }
        }
        Err(Why::Moved.into())
    }
}

#[cfg(test)]
mod tests;
