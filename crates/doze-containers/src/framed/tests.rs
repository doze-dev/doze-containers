//! Sessions on plain socket pairs and on a fake helper's pool, with a guest that relays as the agent does.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // WHY: tests

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use doze_containers_proto::frames::{Deframer, push_frame};

use super::{Arc, Framed};
use crate::agent::Duplex;

const WINDOWS: Option<doze_session::Windows> = Some(doze_session::Windows::ASKED);

/// A socket pair whose reads and writes give up after 10 s: a test fails, it does not hang.
fn pair() -> (UnixStream, UnixStream) {
    let (a, b) = UnixStream::pair().unwrap();
    for end in [&a, &b] {
        end.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        end.set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
    }
    (a, b)
}

fn deframe(guest: &mut UnixStream) -> Vec<u8> {
    let mut deframer = Deframer::new();
    let mut got = Vec::new();
    let mut chunk = [0u8; 4096];
    while !deframer.ended() {
        let n = guest.read(&mut chunk).unwrap();
        assert!(n > 0, "ended before the end frame");
        deframer
            .feed(&chunk[..n], |p| {
                got.extend_from_slice(p);
                Ok::<(), ()>(())
            })
            .unwrap()
            .unwrap();
    }
    got
}

#[test]
fn bytes_go_as_frames_and_each_end_is_its_empty_frame_with_the_connection_left_open() {
    let (ours, mut guest) = pair();
    let mut stream = Framed::over(Arc::new(ours), None, None);
    let mut down = Vec::new();
    push_frame(&mut down, b"hel");
    push_frame(&mut down, b"lo\n");
    push_frame(&mut down, b"");
    guest.write_all(&down).unwrap();
    // Read a byte at a time across frames, then the end; and again the end.
    let mut got = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).unwrap() == 1 {
        got.push(byte[0]);
    }
    assert_eq!(got, b"hello\n");
    assert_eq!(stream.read(&mut byte).unwrap(), 0);
    stream.write_all(b"input").unwrap();
    stream.close_write();
    assert!(stream.write_all(b"late").is_err(), "nothing after the end");
    assert_eq!(deframe(&mut guest), b"input");
    // Closed after both ends: the session ended whole, nothing is shut or sent after the end frame (and
    // with no connection of the helper's to give back to, the last handle closes it).
    stream.close();
    drop(stream);
    let mut rest = Vec::new();
    guest.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "{rest:?}");
}

#[test]
fn closed_before_the_agents_end_the_session_is_cut_and_a_blocked_reader_wakes() {
    // No read timeout on the engine's end: the reader must be woken by the close (`joined` bounds it).
    let (ours, mut guest) = UnixStream::pair().unwrap();
    guest
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let stream = Framed::over(Arc::new(ours), None, None);
    let mut reader = stream.split().unwrap();
    let blocked = std::thread::spawn(move || reader.read(&mut [0u8; 16]));
    std::thread::sleep(Duration::from_millis(50));
    stream.close();
    let read = crate::testkit::joined(blocked, "the blocked reader wakes");
    assert!(!matches!(read, Ok(n) if n > 0));
    // The agent reads the connection's end (no end frame: the session was cut short).
    let mut rest = Vec::new();
    guest.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
}

#[test]
fn a_large_write_is_cut_into_frames_and_a_connection_cut_inside_a_frame_is_an_error() {
    let (ours, mut guest) = pair();
    let mut stream = Framed::over(Arc::new(ours), None, None);
    let big = vec![9u8; 600 * 1024];
    let writer = {
        let mut w = stream.split().unwrap();
        let big = big.clone();
        std::thread::spawn(move || {
            w.write_all(&big).unwrap();
            w.close_write();
        })
    };
    assert_eq!(deframe(&mut guest), big);
    crate::testkit::joined(writer, "the large write");
    guest.write_all(&[0, 0, 0, 10, 1, 2]).unwrap();
    drop(guest);
    let mut got = [0u8; 16];
    assert_eq!(stream.read(&mut got).unwrap(), 2);
    assert!(stream.read(&mut got).is_err());
}

#[test]
fn as_a_unix_socket_the_session_is_carried_both_ways() {
    let (ours, mut guest) = pair();
    let stream = Framed::over(Arc::new(ours), None, None);
    let mut socket = stream.unix().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    drop(stream);
    let mut down = Vec::new();
    push_frame(&mut down, b"GET / HTTP/1.0\r\n\r\n");
    push_frame(&mut down, b"");
    guest.write_all(&down).unwrap();
    // (The session ends this direction with a half-close of the pair: read as `testkit::read_to_end` says.)
    let request = crate::testkit::read_to_end(&socket, "the request and its end");
    assert_eq!(request, b"GET / HTTP/1.0\r\n\r\n");
    socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(deframe(&mut guest), b"HTTP/1.0 200 OK\r\n\r\n");
}

/// A guest's end of a dial-port connection: session after session, each opened by a line, its stream an echo
/// of the input after a greeting, carried by the agent's own relay. Counts its sessions.
fn guest(end: UnixStream, sessions: std::sync::mpsc::Sender<()>) {
    let mut held = Vec::new();
    loop {
        while !held.contains(&b'\n') {
            let mut chunk = [0u8; 256];
            match (&end).read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => held.extend_from_slice(&chunk[..n]),
            }
        }
        let at = held.iter().position(|b| *b == b'\n').unwrap();
        let rest = held.split_off(at + 1);
        let (local, handler) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let mut handler = handler;
            handler
                .write_all(b"{\"proto\":2,\"peer\":\"agent\"}\n")
                .unwrap();
            // The relay ends the input with a half-close of the pair. Not a blocking read to the end: macOS
            // now and then leaves one asleep on such a half-close, and the session then never got its echo
            // (about 1 session in 15,000 with three of these tests at once; `testkit::read_to_end`).
            let input = crate::testkit::read_to_end(&handler, "the handler's input and its end");
            handler.write_all(&input).unwrap();
        });
        match doze_guest::session::relay(&end, &rest, WINDOWS, &local) {
            Some(after) => held = after,
            None => return,
        }
        let _ = sessions.send(());
    }
}

/// Five sessions one after another, each on a connection the pool hands out, served by a guest on every
/// connection the helper makes; the helper hands over its top-ups `late`, and the next session is taken
/// `between` after the last ended.
fn sessions_end_whole(name: &str, late: Duration, between: Duration) {
    let dir = std::env::temp_dir().join(format!("dzc-framed-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let crate::handover::fake::Helper {
        path,
        guest: ends,
        released,
    } = crate::handover::fake::helper_late(&dir, true, late);
    let handover = crate::handover::Handover::open(&path, 10_242).unwrap();
    let (done, sessions) = std::sync::mpsc::channel();
    // A guest on every connection the helper makes, the pool's top-ups too: the pool hands out the last
    // connection that became idle, which is a top-up if one landed after the last session gave its own back.
    // (Guests on only the first `LOW` left such a session unanswered, and the test waited for ever.)
    std::thread::spawn(move || {
        while let Ok(end) = ends.recv_timeout(Duration::from_secs(30)) {
            let done = done.clone();
            std::thread::spawn(move || guest(end, done));
        }
    });
    for n in 0..5 {
        let session = handover.take(Duration::from_secs(5)).unwrap();
        // Bounded: a connection no guest serves fails the test here instead of hanging it.
        session
            .stream()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        session.stream().write_all(b"{\"stream\":\"x\"}\n").unwrap();
        let mut stream = Framed::new(session, WINDOWS);
        let mut greeting = [0u8; 27];
        stream.read_exact(&mut greeting).unwrap_or_else(|e| {
            panic!("session {n}: no greeting within 5 s ({e}): no guest serves its connection")
        });
        stream.write_all(format!("input {n}").as_bytes()).unwrap();
        stream.close_write();
        let mut back = Vec::new();
        stream.read_to_end(&mut back).unwrap_or_else(|e| {
            panic!("session {n}: no echo and end within 5 s ({e}); so far {back:?}")
        });
        assert_eq!(back, format!("input {n}").as_bytes());
        drop(stream);
        sessions.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(between);
    }
    // Every session ended whole: no connection was closed, so the helper was told of none.
    assert!(released.try_recv().is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_that_ended_whole_gives_its_connection_back_for_the_next() {
    sessions_end_whole("now", Duration::ZERO, Duration::ZERO);
}

/// The interleaving that hung the test suite (over an hour at 0% CPU, under load): the pool's top-up
/// came after a session had given its connection back, so the next session was handed a newer connection.
#[test]
fn a_session_on_a_connection_made_after_the_last_was_given_back_is_served() {
    // Top-ups land 30, 60, .. ms after the first take; the sessions are 50 ms apart: each top-up lands after
    // a session gave its connection back, and the next session takes the newest.
    sessions_end_whole("late", Duration::from_millis(30), Duration::from_millis(50));
}
