#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // WHY: tests

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use doze_containers_proto::frames::{Deframer, push_frame};

use super::{Framed, relay};

/// What `stream` carries up to its end, waited for at most 30 s. Not one blocking `read_to_end`: these tests
/// run on macOS too, which now and then does not wake a `read` asleep on a Unix socket when the peer half-closes
/// just as the read goes to sleep, and the relay ends the handler's input that way. The end is there all the
/// same, so each read gives up after 50 ms and the next one finds it. (On Linux, where the agent runs, the
/// read is woken.)
fn to_end(stream: &UnixStream) -> Vec<u8> {
    // macOS refuses socket options (EINVAL) on a socket whose peer has already closed, which the relay can do before
    // this runs (CI's macos-check, 2026-12-08). Then the end is already there and a read cannot sleep past it, so
    // the timeout is not needed; any other refusal is still a failure.
    if let Err(e) = stream.set_read_timeout(Some(Duration::from_millis(50))) {
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{e}");
    }
    let until = std::time::Instant::now() + Duration::from_secs(30);
    let (mut got, mut chunk) = (Vec::new(), [0u8; 4096]);
    loop {
        match (&mut &*stream).read(&mut chunk) {
            Ok(0) => return got,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                assert!(std::time::Instant::now() < until, "no end within 30 s");
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Reads frames from `engine` until the end frame: the payload.
fn frames_from(engine: &mut UnixStream) -> Vec<u8> {
    let mut deframer = Deframer::new();
    let mut got = Vec::new();
    let mut chunk = [0u8; 4096];
    while !deframer.ended() {
        let n = engine.read(&mut chunk).unwrap();
        assert!(n > 0, "the connection ended before the end frame");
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
fn a_session_carries_both_ways_ends_by_frames_and_leaves_the_next_line() {
    let (wire, mut engine) = UnixStream::pair().unwrap();
    let (local, handler) = UnixStream::pair().unwrap();
    // The handler: a greeting, then what it reads back with "echo:" before it, and its half-close at the
    // end of its input (as `cat` would end).
    let echo = std::thread::spawn(move || {
        let mut handler = handler;
        handler.write_all(b"hello\n").unwrap();
        let input = to_end(&handler);
        handler.write_all(b"echo:").unwrap();
        handler.write_all(&input).unwrap();
        handler.shutdown(Shutdown::Write).unwrap();
    });
    let mut up = Vec::new();
    push_frame(&mut up, b"in");
    let first = up.clone();
    let mut rest = Vec::new();
    push_frame(&mut rest, b"put\n");
    push_frame(&mut rest, b"");
    rest.extend_from_slice(b"{\"next\":1}\n");
    engine.write_all(&rest).unwrap();
    let after = relay(&wire, &first, None, &local).unwrap();
    echo.join().unwrap();
    // The next session's line, or the part of it read past the end frame.
    assert!(b"{\"next\":1}\n".starts_with(&after), "{after:?}");
    assert_eq!(frames_from(&mut engine), b"hello\necho:input\n");
    // The connection was not closed: it carries the next session.
    engine
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    assert!(
        engine.read(&mut [0u8; 1]).is_err(),
        "nothing more, and no end"
    );
}

#[test]
fn the_engine_gone_without_its_end_frame_cuts_the_session_and_the_handler_sees_it() {
    let (wire, mut engine) = UnixStream::pair().unwrap();
    let (local, mut handler) = UnixStream::pair().unwrap();
    let mut some = Vec::new();
    push_frame(&mut some, b"partial");
    engine.write_all(&some).unwrap();
    drop(engine);
    let watcher = std::thread::spawn(move || {
        let got = to_end(&handler);
        // Its writes fail once the relay has shut its side both ways.
        let gone = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            handler.write_all(b"x").is_err()
        });
        (got, gone)
    });
    assert_eq!(relay(&wire, &[], None, &local), None);
    drop(local);
    let (got, gone) = watcher.join().unwrap();
    assert_eq!(got, b"partial");
    assert!(gone);
}

#[test]
fn input_the_handler_no_longer_takes_is_dropped_and_the_session_still_ends_whole() {
    let (wire, mut engine) = UnixStream::pair().unwrap();
    let (local, handler) = UnixStream::pair().unwrap();
    // The handler writes its output and closes at once, both ways, reading nothing (a process without input).
    handler.shutdown(Shutdown::Both).unwrap();
    drop(handler);
    let mut up = Vec::new();
    for _ in 0..64 {
        push_frame(&mut up, &[7u8; 16 * 1024]);
    }
    push_frame(&mut up, b"");
    let sender = std::thread::spawn(move || {
        engine.write_all(&up).unwrap();
        frames_from(&mut engine)
    });
    assert_eq!(relay(&wire, &[], None, &local), Some(Vec::new()));
    assert_eq!(sender.join().unwrap(), b"");
}

#[test]
fn served_straight_on_the_frames_a_session_reads_writes_and_leaves_the_next_line() {
    let (wire, mut engine) = UnixStream::pair().unwrap();
    // The opening read brought part of a header with it; the rest arrives in pieces, frames of every size,
    // the end frame and the next session's line in one write.
    let mut all = Vec::new();
    push_frame(&mut all, b"ab");
    push_frame(&mut all, &vec![5u8; 300 * 1024]);
    push_frame(&mut all, b"cd");
    push_frame(&mut all, b"");
    all.extend_from_slice(b"{\"next\":2}\n");
    let (first, rest) = all.split_at(3);
    let writer = {
        let rest = rest.to_vec();
        let mut engine = engine.try_clone().unwrap();
        std::thread::spawn(move || {
            for piece in rest.chunks(70_001) {
                engine.write_all(piece).unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    let framed = Framed::new(&wire, first, None);
    let mut got = Vec::new();
    let mut buffer = vec![0u8; 100 * 1024];
    loop {
        let n = framed.read(&mut buffer).unwrap();
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buffer[..n]);
    }
    writer.join().unwrap();
    let mut want = b"ab".to_vec();
    want.extend_from_slice(&vec![5u8; 300 * 1024]);
    want.extend_from_slice(b"cd");
    assert_eq!(got, want);
    assert_eq!(
        framed.read(&mut buffer).unwrap(),
        0,
        "the end stays the end"
    );
    let reader = std::thread::spawn(move || frames_from(&mut engine));
    framed.write_all(&vec![1u8; 600 * 1024]).unwrap();
    assert_eq!(framed.finish().unwrap(), b"{\"next\":2}\n");
    assert_eq!(reader.join().unwrap(), vec![1u8; 600 * 1024]);
}

#[test]
fn served_straight_input_left_unread_is_dropped_and_the_session_still_ends_whole() {
    let (wire, mut engine) = UnixStream::pair().unwrap();
    let mut up = Vec::new();
    for _ in 0..64 {
        push_frame(&mut up, &[7u8; 16 * 1024]);
    }
    push_frame(&mut up, b"");
    let sender = std::thread::spawn(move || {
        engine.write_all(&up).unwrap();
        frames_from(&mut engine)
    });
    let framed = Framed::new(&wire, &[], None);
    framed.write_all(b"done\n").unwrap();
    assert_eq!(framed.finish(), Some(Vec::new()));
    assert_eq!(sender.join().unwrap(), b"done\n");
}

#[test]
fn served_straight_the_engine_gone_inside_a_frame_is_an_error_and_the_session_is_cut() {
    let (wire, mut engine) = UnixStream::pair().unwrap();
    engine.write_all(&[0, 0, 0, 10, 1, 2]).unwrap();
    drop(engine);
    let framed = Framed::new(&wire, &[], None);
    let mut buffer = [0u8; 16];
    assert_eq!(framed.read(&mut buffer).unwrap(), 2);
    assert!(framed.read(&mut buffer).is_err());
    assert_eq!(framed.finish(), None);
}
