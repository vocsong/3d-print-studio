//! Questions to a service on this computer. Nothing leaves it.

use super::*;
use crate::web::ask;
use rustls::{
    ServerConfig, ServerConnection,
    pki_types::{CertificateDer, PrivateKeyDer},
};
use serde_json::json;
use std::{net::TcpListener, sync::mpsc::Receiver, thread::JoinHandle};

/// For `service.example` and `files.example`.
const CERTIFICATE: &[u8] = include_bytes!("../../tests/data/made-up-service.cert.der");
const KEY: &[u8] = include_bytes!("../../tests/data/made-up-service.key.der");
const HOSTS: &[&str] = &["service.example", "files.example"];
const URL: &str = "https://service.example/things?q=cup";

struct Service {
    web: PublicWeb,
    /// Every question as it came in.
    heard: Receiver<String>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        // It ends by itself once it has given all its answers.
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

/// Answers each connection with the next of these, piece by piece, and hangs up.
fn service(answers: Vec<Vec<&'static [u8]>>) -> Service {
    let certificate = CertificateDer::from(CERTIFICATE.to_vec());
    let key = PrivateKeyDer::try_from(KEY.to_vec()).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key)
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(certificate).unwrap();
    let mut web = PublicWeb::with_roots(roots);
    web.at = Some(listener.local_addr().unwrap());
    let (tell, heard) = channel();
    let thread = thread::spawn(move || {
        for answer in answers {
            let (socket, _) = listener.accept().unwrap();
            let limit = Some(Duration::from_secs(5));
            socket.set_read_timeout(limit).unwrap();
            let connection = ServerConnection::new(config.clone()).unwrap();
            let mut stream = StreamOwned::new(connection, socket);
            let mut question = Vec::new();
            let mut part = [0; 4096];
            let whole = |question: &[u8]| {
                let text = String::from_utf8_lossy(question).into_owned();
                let (head, body) = text.split_once("\r\n\r\n")?;
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "));
                let length: usize = length.map_or(0, |length| length.parse().unwrap());
                (body.len() == length).then_some(text.clone())
            };
            let question = loop {
                match stream.read(&mut part) {
                    Ok(size @ 1..) => question.extend(&part[..size]),
                    // It didn't like the certificate, or gave up.
                    _ => break None,
                }
                if let Some(text) = whole(&question) {
                    break Some(text);
                }
            };
            let Some(question) = question else { continue };
            tell.send(question).unwrap();
            for part in answer {
                if part == b"wait" {
                    thread::sleep(Duration::from_millis(400));
                } else if part == b"break off" {
                    // Without saying goodbye.
                    let _ = stream.sock.shutdown(std::net::Shutdown::Both);
                } else if stream
                    .write_all(part)
                    .and_then(|()| stream.flush())
                    .is_err()
                {
                    break;
                }
            }
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    });
    Service {
        web,
        heard,
        thread: Some(thread),
    }
}

fn once(answer: &[&'static [u8]]) -> Service {
    service(vec![answer.to_vec()])
}

fn text(web: &PublicWeb, request: &Request<'_>) -> Result<String, Problem> {
    let mut answer = Vec::new();
    web.ask(request, &mut answer)?;
    Ok(String::from_utf8(answer).unwrap())
}

#[test]
fn a_question_is_asked_once_and_answered() {
    let key = Secret::new("k3y".to_owned());
    let answer: &[&[u8]] = &[
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nRetry-",
        b"After: 7\r\nContent-Length: 11\r\n\r\n{\"cups\"",
        b": 3}",
    ];
    let service = once(answer);
    let body = json!({"a": "\u{e4}"});
    let request = Request {
        key: Some(Key::Bearer(&key)),
        body: Some(&body),
        ..Request::new(URL, HOSTS)
    };
    assert_eq!(
        ask(&service.web, &request),
        Ok((json!({"cups": 3}), Some(7)))
    );
    let heard: Vec<_> = service.heard.iter().collect();
    let [question] = &heard[..] else {
        panic!("{heard:?}");
    };
    let (head, sent) = question.split_once("\r\n\r\n").unwrap();
    assert_eq!(sent, "{\"a\":\"\u{e4}\"}");
    let lines: Vec<_> = head.lines().collect();
    assert_eq!(lines[0], "POST /things?q=cup HTTP/1.1");
    for line in [
        "Host: service.example",
        "User-Agent: Vocs3DStudio/1",
        "Accept-Encoding: identity",
        "Authorization: Bearer k3y",
        "Content-Type: application/json",
        "Content-Length: 10",
    ] {
        assert!(lines.contains(&line), "{line} isn't in {head}");
    }
}

#[test]
fn keys_go_where_the_service_wants_them() {
    const DONE: &[&[u8]] = &[b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"];
    let key = Secret::new("k&3".to_owned());
    for (place, expected) in [
        (
            Key::Header("X-Key", &key),
            "GET /things?q=cup HTTP/1.1|X-Key: k&3",
        ),
        (
            Key::Question("key", &key),
            "GET /things?q=cup&key=k%263 HTTP/1.1|",
        ),
    ] {
        let service = once(DONE);
        let request = Request {
            key: Some(place),
            ..Request::new(URL, HOSTS)
        };
        assert_eq!(text(&service.web, &request).as_deref(), Ok(""));
        let question = service.heard.recv().unwrap();
        let (first, header) = expected.split_once('|').unwrap();
        assert_eq!(question.lines().next(), Some(first));
        assert!(question.contains(header) && !question.contains("Authorization"));
    }
    // One that could start a new line isn't sent at all.
    let odd = Secret::new("a\r\nHost: b".to_owned());
    let web = PublicWeb::with_roots(RootCertStore::empty());
    let request = Request {
        key: Some(Key::Bearer(&odd)),
        ..Request::new(URL, HOSTS)
    };
    assert_eq!(text(&web, &request).unwrap_err().why, Why::Key);
}

#[test]
fn answers_of_every_length_are_read_to_the_end() {
    for (answer, expected) in [
        (
            &[&b"HTTP/1.1 200 OK\r\n\r\nuntil it hangs up"[..]][..],
            "until it hangs up",
        ),
        (
            &[b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"],
            "ok",
        ),
        (
            &[
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nin p",
                b"\r\nA;x=y\r\nieces, and",
                b"\r\n5\r\n more\r\n0\r\nX-Last: 1\r\n\r\n",
            ],
            "in pieces, and more",
        ),
    ] {
        let service = once(answer);
        assert_eq!(
            text(&service.web, &Request::new(URL, HOSTS)).as_deref(),
            Ok(expected)
        );
    }
}

#[test]
fn what_goes_wrong_is_told_apart() {
    let why = |answer: &[&'static [u8]]| {
        let service = once(answer);
        let request = Request {
            most: 20,
            within: Duration::from_millis(900),
            ..Request::new(URL, HOSTS)
        };
        let problem = text(&service.web, &request).unwrap_err();
        (problem.why, problem.status, problem.wait)
    };
    for (status, expected) in [
        ("401", Why::Key),
        ("402", Why::Payment),
        ("403", Why::Denied),
        ("404", Why::Missing),
        ("410", Why::Missing),
        ("429", Why::TooMany),
        ("400", Why::Refused),
        ("500", Why::Down),
        ("503", Why::Down),
        ("206", Why::Broken),
    ] {
        let answer =
            format!("HTTP/1.1 {status} X\r\nRetry-After: 99999\r\nContent-Length: 0\r\n\r\n");
        let answer: &'static str = Box::leak(answer.into_boxed_str());
        let found = why(&[answer.as_bytes()]);
        assert_eq!(
            found,
            (expected, status.parse().ok(), Some(3600)),
            "{status}"
        );
    }
    let ok = Some(200);
    for (answer, expected) in [
        // Longer than it may be, whether it says so or not.
        (&[&b"HTTP/1.1 200 OK\r\nContent-Length: 21\r\n\r\n"[..]][..], (Why::TooLong, ok)),
        (&[b"HTTP/1.1 200 OK\r\n\r\n123456789012345678901"], (Why::TooLong, ok)),
        (
            &[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFF\r\n123456789012345678901"],
            (Why::TooLong, ok),
        ),
        // It breaks off.
        (&[b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n1234"], (Why::Broken, ok)),
        (&[b"HTTP/1.1 200 OK\r\n\r\n1234", b"break off"], (Why::Broken, ok)),
        (&[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n12"], (Why::Broken, ok)),
        (&[b"HTTP/1.1 200 OK\r\nContent-"], (Why::Broken, None)),
        // Two programs could understand these differently.
        (
            &[b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nabc"],
            (Why::Broken, None),
        ),
        (
            &[b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"],
            (Why::Broken, None),
        ),
        (&[b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\nab"], (Why::Broken, None)),
        (&[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n"], (Why::Broken, None)),
        (&[b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\nab"], (Why::Broken, ok)),
        (&[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"], (Why::Broken, ok)),
        (&[b"something else\r\n\r\n"], (Why::Broken, None)),
        // It takes too long, although something comes in all the time.
        (
            &[b"HTTP/1.1 200 OK\r\n\r\n", b"a", b"wait", b"b", b"wait", b"c", b"wait", b"d"],
            (Why::Late, ok),
        ),
    ] {
        let (found, status, _) = why(answer);
        assert_eq!((found, status), expected, "{:?}", String::from_utf8_lossy(answer[0]));
    }
    // JSON that says something twice says nothing.
    let service = once(&[b"HTTP/1.1 200 OK\r\n\r\n{\"a\": 1, \"a\": 2}"]);
    let odd = ask(&service.web, &Request::new(URL, HOSTS));
    assert_eq!(odd.unwrap_err().why, Why::Odd);
}

#[test]
fn it_only_goes_where_it_may() {
    let web = PublicWeb::with_roots(RootCertStore::empty());
    for url in [
        "http://service.example/",
        "https://other.example/",
        "https://service.example.evil.example/",
        "https://service.example:444/",
        "https://service.example@evil.example/",
        "nonsense",
    ] {
        let problem = text(&web, &Request::new(url, HOSTS)).unwrap_err();
        assert_eq!(problem, Why::Link.into(), "{url}");
    }

    let moved = |to: &str| -> Vec<&'static [u8]> {
        let answer = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n");
        vec![Box::leak(answer.into_boxed_str()).as_bytes()]
    };
    let done: Vec<&[u8]> = vec![b"HTTP/1.1 200 OK\r\n\r\nhere"];
    let service = |all: Vec<Vec<&'static [u8]>>| service(all);
    let with = |moves| Request {
        moves,
        ..Request::new(URL, HOSTS)
    };
    let there = service(vec![
        moved("/a"),
        moved("https://files.example/b"),
        done.clone(),
    ]);
    assert_eq!(text(&there.web, &with(2)).as_deref(), Ok("here"));
    let places: Vec<_> = there.heard.iter().take(3).collect();
    assert!(places[1].starts_with("GET /a HTTP") && places[2].contains("Host: files.example"));
    drop(there);
    let twice = service(vec![moved("/a"), moved("/b")]);
    assert_eq!(text(&twice.web, &with(1)).unwrap_err().why, Why::Moved);
    drop(twice);
    for to in [
        "https://evil.example/",
        "http://files.example/",
        "//evil.example/",
        "x",
    ] {
        let away = service(vec![moved(to)]);
        assert_eq!(
            text(&away.web, &with(2)).unwrap_err().why,
            Why::Moved,
            "{to}"
        );
    }
    // A key never goes along to another place, and neither does what was asked.
    let (key, body) = (Secret::new("k3y".to_owned()), json!({}));
    for (key, body) in [(Some(Key::Bearer(&key)), None), (None, Some(&body))] {
        let away = service(vec![moved("https://files.example/")]);
        let request = Request {
            key,
            body,
            ..with(2)
        };
        assert_eq!(text(&away.web, &request).unwrap_err().why, Why::Moved);
    }
}

#[test]
fn nothing_is_sent_to_somebody_who_only_pretends() {
    let service = service(vec![vec![]]);
    let mut other = PublicWeb::new();
    other.at = service.web.at;
    let key = Secret::new("k3y".to_owned());
    let request = Request {
        key: Some(Key::Bearer(&key)),
        ..Request::new(URL, HOSTS)
    };
    assert_eq!(text(&other, &request).unwrap_err().why, Why::Certificate);
    assert!(service.heard.iter().next().is_none());

    // It's somebody, but not the one that was asked for.
    let known = self::service(vec![vec![]]);
    let request = Request::new("https://other.example/", &["other.example"]);
    assert_eq!(
        text(&known.web, &request).unwrap_err().why,
        Why::Certificate
    );
}

#[test]
fn only_public_addresses_count() {
    for good in [
        "1.1.1.1",
        "93.184.216.34",
        "172.32.0.1",
        "100.63.0.1",
        "2606:4700::1111",
    ] {
        assert!(is_public(good.parse().unwrap()), "{good}");
    }
    for bad in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.0.0.8",
        "192.0.2.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::1",
        "::ffff:1.1.1.1",
        "64:ff9b::1.1.1.1",
        "fc00::1",
        "fe80::1",
        "ff02::1",
        "2001::1",
        "2001:db8::1",
        "2002:101:101::1",
        "3fff::1",
    ] {
        assert!(!is_public(bad.parse().unwrap()), "{bad}");
    }
    let all = |list: &[&str]| {
        let addresses = list
            .iter()
            .map(|text| SocketAddr::new(text.parse().unwrap(), PORT));
        check(addresses.collect()).map_err(|problem| problem.why)
    };
    assert_eq!(all(&["1.1.1.1", "1.1.1.1", "1.0.0.1"]).unwrap().len(), 2);
    // One bad one is enough.
    assert_eq!(all(&["1.1.1.1", "192.168.1.1"]), Err(Why::Address));
    assert_eq!(all(&[]), Err(Why::Name));
}

#[test]
fn only_so_much_goes_on_at_once() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let turns: Vec<_> = (0..3).map(|_| Turn::take(&COUNT, 3).unwrap()).collect();
    assert_eq!(Turn::take(&COUNT, 3).err(), Some(Why::Busy.into()));
    drop(turns);
    assert!(Turn::take(&COUNT, 3).is_ok());
}

#[test]
fn it_knows_whether_anything_was_sent() {
    let request = Request::new(URL, HOSTS);
    let at = |address: Option<SocketAddr>| {
        let mut web = PublicWeb::new();
        web.at = address;
        web
    };
    // Nobody is there any more.
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let refused = text(&at(nobody.ok()), &request).unwrap_err();
    assert!(refused.unsent, "{refused:?}");
    // Somebody is, but not the right one.
    let service = once(&[b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"]);
    let refused = text(&at(service.web.at), &request).unwrap_err();
    assert!(
        refused.unsent && refused.why == Why::Certificate,
        "{refused:?}"
    );
    // From here on, it's not certain.
    let service = once(&[b"break off"]);
    let lost = text(&service.web, &request).unwrap_err();
    assert!(!lost.unsent && lost.status.is_none(), "{lost:?}");
    let service = once(&[b"HTTP/1.1 500 Oh\r\nContent-Length: 0\r\n\r\n"]);
    let down = text(&service.web, &request).unwrap_err();
    assert_eq!((down.unsent, down.status), (false, Some(500)));
}
