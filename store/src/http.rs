// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall
// Adapted from plasma-core 99946d81, store/plasma-core-store-server/src/http.rs, changed 2026-12.

//! HTTP/1.1, as little of it as Spin's database client needs: `POST` with a
//! `Content-Length` body and an answer with a length. Everything else is
//! refused rather than guessed at, and nothing is buffered without a bound.
//! The head is read and the token checked **before the body is read**, so a
//! caller without the token costs a few KiB.

use crate::server::{Server, limits};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(status: u16, message: &str) -> Response {
        Response {
            status,
            content_type: "text/plain",
            body: message.as_bytes().to_vec(),
        }
    }

    pub fn json<T: serde::Serialize>(status: u16, value: &T) -> Response {
        match serde_json::to_vec(value) {
            Ok(body) => Response {
                status,
                content_type: "application/json",
                body,
            },
            Err(_) => Response::text(500, "could not write the answer"),
        }
    }

    fn reason(&self) -> &'static str {
        match self.status {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            404 => "Not Found",
            405 => "Method Not Allowed",
            411 => "Length Required",
            413 => "Payload Too Large",
            431 => "Request Header Fields Too Large",
            503 => "Service Unavailable",
            _ => "Error",
        }
    }

    fn write_to(&self, out: &mut impl Write, keep_alive: bool) -> std::io::Result<()> {
        let head = format!(
            "HTTP/1.1 {} {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: {}\r\n\r\n",
            self.status,
            self.reason(),
            self.content_type,
            self.body.len(),
            if keep_alive { "keep-alive" } else { "close" }
        );
        out.write_all(head.as_bytes())?;
        out.write_all(&self.body)?;
        out.flush()
    }
}

/// The request line and the headers: enough to route and to check the token.
/// The body is still on the socket when this is in hand.
struct Head {
    method: String,
    path: String,
    authorization: Option<String>,
    length: Option<usize>,
}

/// Why a request was not understood.
#[derive(Debug, PartialEq, Eq)]
enum Bad {
    /// Nothing more came. No answer is owed.
    Eof,
    HeaderTooLarge,
    BodyTooLarge,
    LengthRequired,
    Malformed(&'static str),
}

impl Bad {
    fn response(&self) -> Response {
        match self {
            Bad::Eof => Response::text(400, "empty request"),
            Bad::HeaderTooLarge => Response::text(431, "headers too large"),
            Bad::BodyTooLarge => Response::text(413, "body too large"),
            Bad::LengthRequired => Response::text(411, "a content-length is required"),
            Bad::Malformed(what) => Response::text(400, what),
        }
    }
}

fn read_head(reader: &mut impl BufRead) -> Result<Head, Bad> {
    let mut head = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = read_line(reader, &mut line, limits::MAX_HEADER_BYTES);
        // A socket that closes or times out between two requests is not a
        // request, and gets no answer that a client could take for one.
        if head.is_empty() && line.is_empty() {
            return Err(Bad::Eof);
        }
        if read? == 0 {
            return Err(Bad::Malformed("truncated headers"));
        }
        head.extend_from_slice(&line);
        if head.len() > limits::MAX_HEADER_BYTES {
            return Err(Bad::HeaderTooLarge);
        }
        // CRLF ends a line and nothing else does: two readers that disagree
        // about where a header ends disagree about where a request ends.
        match line.strip_suffix(b"\r\n") {
            Some(content) if !content.contains(&b'\r') => {}
            _ => return Err(Bad::Malformed("a line not ended by CRLF")),
        }
        if line == b"\r\n" {
            break;
        }
    }
    let text = String::from_utf8(head).map_err(|_| Bad::Malformed("headers are not text"))?;
    // On CRLF only: `str::lines` would also split on a bare LF.
    let mut lines = text.split("\r\n");
    let start = lines.next().ok_or(Bad::Malformed("no request line"))?;
    let mut parts = start.split(' ');
    let (Some(method), Some(path), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Bad::Malformed("malformed request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Bad::Malformed("only HTTP/1.x is served"));
    }

    let mut authorization = None;
    let mut length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(Bad::Malformed("malformed header"));
        };
        let value = value.trim();
        // A header sent twice is refused, not resolved.
        match name.to_ascii_lowercase().as_str() {
            "authorization" if authorization.is_some() => {
                return Err(Bad::Malformed("a second authorization header"));
            }
            "authorization" => authorization = Some(value.to_string()),
            "content-length" if length.is_some() => {
                return Err(Bad::Malformed("a second content-length header"));
            }
            "content-length" => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(Bad::Malformed("malformed content-length"));
                }
                length = Some(value.parse().map_err(|_| Bad::BodyTooLarge)?);
            }
            "transfer-encoding" => {
                return Err(Bad::Malformed("transfer-encoding is not served"));
            }
            // A space before the colon would name a header two ways.
            other if other.trim() != other => {
                return Err(Bad::Malformed("malformed header"));
            }
            _ => {}
        }
    }
    // Bounded here, while it is only a number.
    if method == "POST" {
        match length {
            None => return Err(Bad::LengthRequired),
            Some(n) if n > limits::MAX_BODY_BYTES => return Err(Bad::BodyTooLarge),
            Some(_) => {}
        }
    }
    Ok(Head {
        method: method.to_string(),
        path: path.to_string(),
        authorization,
        length,
    })
}

/// `read_until` with a cap, so that a line without an end has one.
fn read_line(reader: &mut impl BufRead, out: &mut Vec<u8>, cap: usize) -> Result<usize, Bad> {
    let mut total = 0;
    loop {
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Bad::Malformed("read failed")),
        };
        if available.is_empty() {
            return Ok(total);
        }
        match available.iter().position(|b| *b == b'\n') {
            Some(i) => {
                out.extend_from_slice(&available[..=i]);
                reader.consume(i + 1);
                return Ok(total + i + 1);
            }
            None => {
                let n = available.len();
                out.extend_from_slice(available);
                reader.consume(n);
                total += n;
                if total > cap {
                    return Err(Bad::HeaderTooLarge);
                }
            }
        }
    }
}

/// Health, then the token, then the body, then the route, in that order.
fn respond(server: &Server, reader: &mut impl BufRead, head: &Head) -> Response {
    // Open on purpose, and it says only that the process is listening: a probe
    // holds no token.
    if head.method == "GET" && head.path == "/health" {
        return Response::text(200, "ok");
    }
    if head.method != "POST" {
        return Response::text(405, "method not served");
    }
    // A caller's path is not logged as it came: only the routes we have.
    let route = match head.path.as_str() {
        "/v3/pipeline" => "/v3/pipeline",
        "/v3/cursor" => "/v3/cursor",
        "/backup/make" => "/backup/make",
        "/backup/part" => "/backup/part",
        "/backup/drop" => "/backup/drop",
        _ => "other",
    };
    // Two doors, each with its own token.
    let backup = route.starts_with("/backup/");
    let sent = head.authorization.as_deref();
    let admitted = if backup {
        server.admits_backup(sent)
    } else {
        server.admits(sent)
    };
    if !admitted {
        eprintln!("store {route} 401");
        return Response::text(401, "unauthorized");
    }
    // `read_head` refused a `POST` with no length and one over the cap.
    let mut body = vec![0u8; head.length.unwrap_or(0).min(limits::MAX_BODY_BYTES)];
    if reader.read_exact(&mut body).is_err() {
        return Response::text(400, "truncated body");
    }
    let started = Instant::now();
    let response = if backup {
        server.handle_backup(route, &body)
    } else {
        server.handle(&head.path, &body)
    };
    // One line for each request: never a statement, a value or the token.
    eprintln!(
        "store {route} {} in={}B out={}B {}ms",
        response.status,
        body.len(),
        response.body.len(),
        started.elapsed().as_millis()
    );
    response
}

/// A socket that is read until a time and no longer.
struct Timed {
    socket: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.socket.set_read_timeout(Some(left))?;
        self.socket.read(buf)
    }
}

/// One connection: requests in turn until it ends.
fn connection(server: &Server, socket: TcpStream) {
    let _ = socket.set_write_timeout(Some(limits::READ_TIMEOUT));
    let _ = socket.set_nodelay(true);
    let Ok(mut out) = socket.try_clone() else {
        return;
    };
    let until = Instant::now();
    let mut reader = BufReader::new(Timed { socket, until });
    loop {
        // The whole of a request, and the wait for it, has one end: a caller that
        // sends a byte now and then does not keep its place.
        reader.get_mut().until = Instant::now() + limits::READ_TIMEOUT;
        let head = match read_head(&mut reader) {
            Ok(head) => head,
            Err(Bad::Eof) => return,
            Err(bad) => {
                let _ = bad.response().write_to(&mut out, false);
                return;
            }
        };
        // Only a 200 keeps the connection, so a body left unread is never
        // taken for the next request.
        let response = respond(server, &mut reader, &head);
        let keep_alive = response.status == 200;
        if response.write_to(&mut out, keep_alive).is_err() || !keep_alive {
            return;
        }
    }
}

/// Every [`limits::TICK`] until `stop` is set, with or without a caller: a held
/// write lock has a time bound. Then one connection of our own to `door`, which
/// ends the wait of [`take`].
fn watch(server: &Server, door: Option<SocketAddr>, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let dropped = server.sweep(limits::STREAM_IDLE);
        if dropped > 0 {
            eprintln!("store rolled back {dropped} idle transaction(s)");
        }
        std::thread::sleep(limits::TICK);
    }
    if door.is_none_or(|door| TcpStream::connect_timeout(&door, limits::DRAIN).is_err()) {
        eprintln!("store cannot reach itself: the stop waits for one more connection");
    }
}

/// Where this process reaches its own listener: one that listens on every
/// address is asked on the machine's own.
fn own_door(listener: &TcpListener) -> Option<SocketAddr> {
    let mut door = listener.local_addr().ok()?;
    if door.ip().is_unspecified() {
        door.set_ip(match door {
            SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    Some(door)
}

/// Serve until `stop` is set, one thread for each connection. Then give the
/// requests in flight a moment, roll back what is held and fold the log into
/// the file.
pub fn serve(server: Arc<Server>, listener: TcpListener, stop: &AtomicBool) {
    let live = Arc::new(AtomicUsize::new(0));
    let door = own_door(&listener);
    std::thread::scope(|threads| {
        threads.spawn(|| watch(&server, door, stop));
        take(&server, &listener, stop, &live);
    });

    let deadline = Instant::now() + limits::DRAIN;
    while live.load(Ordering::Relaxed) > 0 && Instant::now() < deadline {
        std::thread::sleep(limits::TICK);
    }
    server.stop();
    if let Err(fault) = server.checkpoint() {
        // The log is still good and the next start reads it.
        eprintln!("store did not fold its log: {}", fault.code());
    }
}

/// Take connections until `stop` is set. The wait for one has no end and no
/// pause: the memory service makes a new one for every recall and every save,
/// and a listener that looked every 100 ms held each of them up as long.
fn take(server: &Arc<Server>, listener: &TcpListener, stop: &AtomicBool, live: &Arc<AtomicUsize>) {
    while !stop.load(Ordering::Relaxed) {
        let Ok((socket, _)) = listener.accept() else {
            // Out of file handles, as an example: no loop without a pause.
            std::thread::sleep(limits::TICK);
            continue;
        };
        if live.load(Ordering::Relaxed) >= limits::MAX_CONNECTIONS {
            let mut socket = socket;
            let _ = Response::text(503, "too many connections").write_to(&mut socket, false);
            continue;
        }
        live.fetch_add(1, Ordering::Relaxed);
        let server = server.clone();
        let counter = live.clone();
        let spawned = std::thread::Builder::new().name("store-conn".into()).spawn(move || {
            connection(&server, socket);
            counter.fetch_sub(1, Ordering::Relaxed);
        });
        if spawned.is_err() {
            live.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Key;
    use std::io::Read;
    use std::net::SocketAddr;

    fn head(text: &str) -> Result<Head, Bad> {
        read_head(&mut BufReader::new(text.as_bytes()))
    }

    #[test]
    fn a_socket_is_not_read_past_its_time() {
        use std::time::Duration;
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let mut far = TcpStream::connect(listener.local_addr().expect("its address")).expect("a caller");
        let (socket, _) = listener.accept().expect("the call");
        far.write_all(b"ab").expect("sent");
        let until = Instant::now() + Duration::from_secs(5);
        let mut timed = Timed { socket, until };
        let mut one = [0u8; 1];
        assert_eq!(timed.read(&mut one).expect("read in time"), 1);
        timed.until = Instant::now();
        let late = timed.read(&mut one).expect_err("the time is up");
        assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_plain_request_head_is_read() {
        let got = head("POST /v3/cursor HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}");
        let got = got.expect("a head");
        assert_eq!((got.method.as_str(), got.length), ("POST", Some(2)));
        assert_eq!(got.authorization, None);
    }

    #[test]
    fn what_is_not_understood_is_refused() {
        let start = "POST /v3/cursor HTTP/1.1\r\n";
        let too_long = format!("{start}x: {}\r\n\r\n", "a".repeat(limits::MAX_HEADER_BYTES));
        let huge = format!("{start}content-length: {}\r\n\r\n", limits::MAX_BODY_BYTES + 1);
        for (text, want) in [
            (String::new(), Bad::Eof),
            (format!("{start}\r\n"), Bad::LengthRequired),
            (huge, Bad::BodyTooLarge),
            (too_long, Bad::HeaderTooLarge),
        ] {
            assert_eq!(head(&text).err(), Some(want), "{text:.60}");
        }
        for rest in [
            "content-length: 1\r\ncontent-length: 1\r\n\r\n",
            "authorization: a\r\nAuthorization: b\r\ncontent-length: 0\r\n\r\n",
            "transfer-encoding: chunked\r\ncontent-length: 0\r\n\r\n",
            "content-length : 0\r\n\r\n",
            "content-length: +0\r\n\r\n",
            "content-length: 0\n\r\n",
            "x: a\rb\r\ncontent-length: 0\r\n\r\n",
            "no colon\r\n\r\n",
            "content-length: 0\r\n",
        ] {
            let got = head(&format!("{start}{rest}")).err();
            assert!(matches!(got, Some(Bad::Malformed(_))), "{rest:?}: {got:?}");
        }
    }

    struct Dir(std::path::PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Made up: not a token of anything.
    fn token() -> String {
        "made-up-".repeat(5)
    }

    fn ask(addr: SocketAddr, request: &str) -> String {
        let mut socket = TcpStream::connect(addr).expect("connect");
        socket.write_all(request.as_bytes()).expect("send");
        socket.shutdown(std::net::Shutdown::Write).expect("end of the request");
        let mut answer = String::new();
        socket.read_to_string(&mut answer).expect("an answer");
        answer
    }

    #[test]
    fn over_a_socket_health_is_open_and_the_rest_wants_the_token() {
        let path = std::env::temp_dir().join(format!("memhttp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a directory for the test");
        let dir = Dir(path);
        // Made up: not a key of anything.
        let key = Key::parse(&"0123456789abcdef".repeat(10)).expect("a made-up key");
        let file = dir.0.join("memory.db");
        drop(crate::make(&file, &key).expect("a new file"));
        let server = Arc::new(Server::open(&file, key, &token()).expect("a server"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let addr = listener.local_addr().expect("its address");
        let stop = Arc::new(AtomicBool::new(false));
        let serving = {
            let (server, stop) = (server.clone(), stop.clone());
            std::thread::spawn(move || serve(server, listener, &stop))
        };

        let health = ask(addr, "GET /health HTTP/1.1\r\n\r\n");
        assert!(health.starts_with("HTTP/1.1 200"), "{health}");
        // Thirty in turn. Each of them waited for the next look of a listener
        // that looked every 100 ms: three seconds.
        let started = Instant::now();
        for _ in 0..30 {
            ask(addr, "GET /health HTTP/1.1\r\n\r\n");
        }
        let took = started.elapsed();
        assert!(took < 10 * limits::TICK, "{took:?}");

        let body = r#"{"baton":null,"requests":[{"type":"get_autocommit"}]}"#;
        let post = |auth: &str| {
            format!(
                "POST /v3/pipeline HTTP/1.1\r\n{auth}content-length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        for auth in ["", "authorization: Bearer no\r\n"] {
            // A body is announced and never sent: the answer does not wait
            // for it, so the token is checked first.
            let unsent = format!("POST /v3/pipeline HTTP/1.1\r\n{auth}content-length: 64\r\n\r\n");
            let answer = ask(addr, &unsent);
            assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
            assert!(answer.contains("connection: close"), "{answer}");
        }
        let answer = ask(addr, &post(&format!("authorization: Bearer {}\r\n", token())));
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("\"is_autocommit\":true"), "{answer}");
        // The backup's door is shut to the service's token.
        let backup = format!(
            "POST /backup/make HTTP/1.1\r\nauthorization: Bearer {}\r\ncontent-length: 0\r\n\r\n",
            token()
        );
        let answer = ask(addr, &backup);
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");

        stop.store(true, Ordering::Relaxed);
        serving.join().expect("the server ends");
        assert_eq!(server.handle("/v3/pipeline", body.as_bytes()).status, 503);
    }
}
