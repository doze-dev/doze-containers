//! The HTTP server's framing: requests cut anywhere, pipelined, with bodies by length and in chunks, the
//! `100 Continue`, and a connection taken over.

use std::io::{Read, Write};

use proptest::prelude::*;

use crate::docker::http::{Body, Conn, Head, parse_head};

/// A connection that hands the client's bytes over in pieces of the sizes given, and keeps what is written.
struct Pieces {
    input: Vec<u8>,
    at: usize,
    sizes: Vec<usize>,
    turn: usize,
    written: Vec<u8>,
}

impl Pieces {
    fn new(input: &[u8], sizes: Vec<usize>) -> Self {
        Self {
            input: input.to_vec(),
            at: 0,
            sizes,
            turn: 0,
            written: Vec::new(),
        }
    }
}

impl crate::docker::http::Stream for Pieces {}

impl Read for Pieces {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let size = self
            .sizes
            .get(self.turn % self.sizes.len().max(1))
            .copied()
            .unwrap_or(1)
            .max(1);
        self.turn += 1;
        let n = size.min(buf.len()).min(self.input.len() - self.at);
        buf[..n].copy_from_slice(&self.input[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Pieces {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.written.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const THREE: &[u8] = b"GET /v1.54/containers/json?all=1 HTTP/1.1\r\nHost: docker\r\nUser-Agent: Docker-Client/29.5.2 (darwin)\r\n\r\n\
POST /v1.54/containers/create?name=web HTTP/1.1\r\nHost: docker\r\nContent-Type: application/json\r\nContent-Length: 18\r\n\r\n{\"Image\":\"alpine\"}\
POST /v1.54/exec/abc/start HTTP/1.1\r\nHost: docker\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n5\r\n{\"Det\r\n9\r\nach\":true\r\n1\r\n}\r\n0\r\n\r\n";

#[allow(clippy::type_complexity)] // WHY: three requests as plain tuples, compared whole
fn three(sizes: Vec<usize>) -> (Vec<(String, String, Vec<u8>)>, Vec<u8>) {
    let mut conn = Conn::new(Pieces::new(THREE, sizes), Vec::new());
    let mut seen = Vec::new();
    while let Some(request) = conn.request().unwrap() {
        seen.push((
            request.head.method.clone(),
            request.head.target.clone(),
            request.body,
        ));
    }
    let (stream, _) = conn.hijack(false, "x").unwrap();
    (seen, stream.written)
}

#[test]
fn three_pipelined_requests_are_read_whole_at_every_split_point() {
    let whole = three(vec![THREE.len()]).0;
    assert_eq!(whole.len(), 3);
    assert_eq!(
        whole[0],
        (
            "GET".into(),
            "/v1.54/containers/json?all=1".into(),
            Vec::new()
        )
    );
    assert_eq!(whole[1].2, b"{\"Image\":\"alpine\"}");
    assert_eq!(whole[2].2, b"{\"Detach\":true}");
    for cut in 1..THREE.len() {
        let (seen, written) = three(vec![cut, THREE.len()]);
        assert_eq!(seen, whole, "cut after {cut} bytes");
        assert!(
            written.starts_with(b"HTTP/1.1 100 Continue\r\n\r\n"),
            "the client that expects it is told to go on"
        );
    }
    assert_eq!(three(vec![1]).0, whole, "a byte at a time");
}

#[test]
fn a_request_that_ends_early_or_is_not_one_is_an_error_and_a_clean_close_is_not() {
    let read = |bytes: &[u8]| Conn::new(Pieces::new(bytes, vec![7]), Vec::new()).request();
    assert!(read(b"").unwrap().is_none());
    assert!(
        read(b"GET / HTTP/1.1\r\nHost: x\r\n").is_err(),
        "the head never ended"
    );
    assert!(
        read(b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nab").is_err(),
        "the body never ended"
    );
    assert!(read(b"GARBAGE\r\n\r\n").is_err());
    assert!(read(b"GET / SPDY/3\r\n\r\n").is_err());
    assert!(
        read(b"POST / HTTP/1.1\r\nContent-Length: 999999999999\r\n\r\n").is_err(),
        "a body over the limit"
    );
    assert!(read(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").is_err());
}

#[test]
fn answers_have_a_length_or_chunks_and_a_head_request_gets_no_body() {
    let mut conn = Conn::new(Pieces::new(b"", vec![1]), Vec::new());
    conn.send(
        200,
        &[("Content-Type", "application/json".to_owned())],
        b"{}",
        false,
    )
    .unwrap();
    conn.send(200, &[], b"OK", true).unwrap();
    conn.send(204, &[], b"", false).unwrap();
    {
        let mut chunked = conn.chunked(200, &[]).unwrap();
        chunked.write_all(b"hello").unwrap();
        chunked.write_all(b"").unwrap();
        chunked.write_all(&[b'x'; 300]).unwrap();
        chunked.finish().unwrap();
    }
    let (stream, _) = conn
        .hijack(true, "application/vnd.docker.raw-stream")
        .unwrap();
    let text = String::from_utf8(stream.written).unwrap();
    let mut parts = text.split("HTTP/1.1 ");
    assert_eq!(parts.next(), Some(""));
    assert_eq!(
        parts.next().unwrap(),
        "200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
    );
    assert_eq!(
        parts.next().unwrap(),
        "200 OK\r\nContent-Length: 2\r\n\r\n",
        "HEAD: the length, not the body"
    );
    assert_eq!(parts.next().unwrap(), "204 No Content\r\n\r\n");
    let chunked = parts.next().unwrap();
    assert!(
        chunked.starts_with("200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n12c\r\nxxx"),
        "{chunked}"
    );
    assert!(chunked.ends_with("\r\n0\r\n\r\n"));
    assert_eq!(
        parts.next().unwrap(),
        "101 UPGRADED\r\nContent-Type: application/vnd.docker.raw-stream\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n"
    );
}

#[test]
fn a_hijack_hands_over_what_the_client_sent_after_its_request() {
    let bytes = b"POST /containers/x/attach?stream=1&stdin=1 HTTP/1.1\r\nUpgrade: tcp\r\nConnection: Upgrade\r\n\r\ntyped early";
    let mut conn = Conn::new(Pieces::new(bytes, vec![bytes.len()]), Vec::new());
    let request = conn.request().unwrap().unwrap();
    assert!(request.head.upgrade());
    let (_, early) = conn.hijack(true, "x").unwrap();
    assert_eq!(
        early, b"typed early",
        "nothing of the stream is lost to the request's reader"
    );
}

#[test]
fn headers_are_found_whatever_their_case() {
    let (head, used) =
        parse_head(b"GET /_ping HTTP/1.1\r\ncontent-LENGTH:  3 \r\nX: a: b\r\n\r\nabc")
            .unwrap()
            .unwrap();
    assert_eq!(
        (head.header("Content-Length"), head.header("x"), used),
        (Some("3"), Some("a: b"), 53)
    );
    assert!(matches!(Body::of(&head).unwrap(), Body::Length(3)));
    assert!(matches!(Body::of(&Head::default()).unwrap(), Body::None));
    assert!(
        parse_head(b"GET /_ping HTTP/1.1\r\nHost")
            .unwrap()
            .is_none()
    );
}

proptest! {
    /// However the bytes are cut up on the way, the same requests come out.
    #[test]
    fn any_cutting_of_the_bytes_gives_the_same_requests(sizes in proptest::collection::vec(1usize..40, 1..20)) {
        prop_assert_eq!(three(sizes).0, three(vec![THREE.len()]).0);
    }
}

#[test]
fn a_body_that_stops_sending_is_given_up_after_the_stall_and_one_that_flows_is_read_whole() {
    use std::io::Read;
    use std::time::Duration;
    struct Slow(u32);
    impl Read for Slow {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                std::thread::sleep(Duration::from_millis(400));
                return Ok(0);
            }
            self.0 -= 1;
            buf[0] = b'x';
            Ok(1)
        }
    }
    let mut stalled =
        crate::transport::StallGuard::new(Slow(3), "cdn.test", Duration::from_millis(100));
    let mut got = Vec::new();
    let err = stalled.read_to_end(&mut got).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    // Named, with the registry that sent the engine there.
    let wire = crate::transport::NoNetwork;
    let wire = crate::remote::GetOnly(Box::new(wire));
    let anyone = doze_dockerapi::body::RegistryAuth::Anonymous;
    let session = crate::remote::Session::new(&wire, "registry.test", anyone);
    let (fault, _) = session.failure(&doze_oci::Error::Io(err));
    assert_eq!(
        fault.message,
        "registry.test: cdn.test sent nothing for 0 seconds"
    );
    assert_eq!(got, b"xxx", "what came before the stall was read");
    let mut whole = Vec::new();
    crate::transport::StallGuard::new(&b"all of it"[..], "cdn.test", Duration::from_millis(100))
        .read_to_end(&mut whole)
        .unwrap();
    assert_eq!(whole, b"all of it");
}

/// The exec hang: a client that half-closed its side first, a thread still reading it, and the connection closed
/// by the server. On macOS the shutdown then fails (ENOTCONN) and sends nothing; the client must still see the end,
/// within the read bound, every time.
#[test]
fn a_client_that_half_closed_first_sees_the_end_when_the_server_closes() {
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    for _ in 0..5 {
        let (ours, mut client) = UnixStream::pair().unwrap();
        let (to_client, mut from_client, close) =
            crate::docker::split_hijacked(ours, Vec::new(), "test".into()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        // The stdin thread of an exec: it reads the client until the end.
        let reading = std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = from_client.read_to_end(&mut sink);
        });
        // The output ended: the server lets go of its writing side and closes the connection.
        drop(to_client);
        close();
        drop(close);
        // (A read timeout cannot be set on a socket in this state on macOS: the read is on a thread.)
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8];
            let _ = tx.send(client.read(&mut buf).map_err(|e| e.kind()));
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(3));
        assert!(
            matches!(got, Ok(Ok(0))),
            "the client must see the end within 3 s, not {got:?}"
        );
        crate::testkit::joined(reading, "the reader of a half-closed client");
    }
}

/// Clients that write and then half-close at once, 8 at a time: the reader of each must see the end as soon as it
/// is there. `rounds` per thread; a round whose end takes more than 200 ms is a missed wake-up (a blocking read
/// left asleep sleeps to its timeout, or for ever with none). Gives the slowest round's time.
fn half_closes_seen_at_once(rounds: usize) -> std::time::Duration {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    let threads: Vec<_> = (0..8u32)
        .map(|t| {
            std::thread::spawn(move || {
                let mut slowest = std::time::Duration::ZERO;
                for round in 0..rounds {
                    let (ours, mut client) = UnixStream::pair().unwrap();
                    let (_to_client, mut from_client, _close) =
                        crate::docker::split_hijacked(ours, Vec::new(), "test".into()).unwrap();
                    // Sizes that fill the socket's buffer (the writer blocks, then writes its last piece and
                    // half-closes just as the reader drains it: the race that loses the wake-up) and tiny ones.
                    let size = if round % 2 == 0 {
                        8193 + (round * 7919 + t as usize * 104_729) % 57_344
                    } else {
                        1 + round % 64
                    };
                    let writer = std::thread::spawn(move || {
                        client.write_all(&vec![7u8; size]).unwrap();
                        client.shutdown(std::net::Shutdown::Write).unwrap();
                        client
                    });
                    let (tx, rx) = std::sync::mpsc::channel();
                    let began = std::time::Instant::now();
                    std::thread::spawn(move || {
                        let mut all = Vec::new();
                        let read = from_client.read_to_end(&mut all).map(|_| all.len());
                        let _ = tx.send((read, began.elapsed()));
                    });
                    let (read, took) = rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap_or_else(|_| panic!("thread {t} round {round}: no end within 5 s"));
                    assert_eq!(read.unwrap(), size);
                    assert!(
                        took < std::time::Duration::from_millis(200),
                        "thread {t} round {round}: the end of {size} bytes took {took:?} (a missed wake-up)"
                    );
                    slowest = slowest.max(took);
                    drop(crate::testkit::joined(writer, "the client's writer"));
                }
                slowest
            })
        })
        .collect();
    // Each thread's every wait is bounded (the end within 5 s, its writer within `PATIENCE`); the stress form
    // runs longer than `PATIENCE` in all, so these joins are not given that bound.
    threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .max()
        .unwrap()
}

#[test]
fn a_clients_half_close_wakes_its_reader() {
    half_closes_seen_at_once(500);
}

/// The stress form (about 1 in 10,000 rounds lost the wake-up with a blocking read on this Mac:
/// `spikes/e0-containers/eofwake/`). `DOZE_CONTAINERS_UNBOUNDED_READS=1` reads without the `poll` wait and fails.
#[test]
#[ignore = "stress: 160,000 connections, about 30 s"]
fn a_clients_half_close_wakes_its_reader_under_stress() {
    let slowest = half_closes_seen_at_once(20_000);
    eprintln!("slowest end: {slowest:?}");
}

/// A reader waiting for a client that says nothing returns as soon as the server closes the connection, not at
/// its safety bound.
#[test]
fn a_waiting_reader_ends_when_the_server_closes() {
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    for _ in 0..20 {
        let (ours, _client) = UnixStream::pair().unwrap();
        let (_to_client, mut from_client, close) =
            crate::docker::split_hijacked(ours, Vec::new(), "test".into()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = tx.send(from_client.read_to_end(&mut sink).map(|_| sink.len()));
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let closed = std::time::Instant::now();
        close();
        let got = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(got.unwrap(), 0);
        assert!(
            closed.elapsed() < std::time::Duration::from_millis(200),
            "the reader ended {:?} after the close",
            closed.elapsed()
        );
    }
}

/// The registry transport opens its connections through doze-dial's race: a name with addresses of both families
/// (`localhost`) reaches a server that listens on IPv4 alone, and the answer comes back as the registry gave it.
#[cfg(feature = "tls")]
#[test]
fn the_registry_transport_reaches_a_server_on_one_family_of_a_name_with_both() {
    use doze_oci::Transport;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap() == 1 {
            head.push(byte[0]);
        }
        conn.write_all(
            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        )
        .unwrap();
    });
    let request = doze_oci::HttpRequest {
        url: format!("http://localhost:{port}/v2/"),
        headers: Vec::new(),
    };
    let started = std::time::Instant::now();
    let mut response = crate::transport::Https::new().send(&request).unwrap();
    let mut body = String::new();
    response.body.read_to_string(&mut body).unwrap();
    assert_eq!((response.status, body.as_str()), (401, "{}"));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}
