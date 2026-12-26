#![allow(clippy::unwrap_used)]
//! A stream between a pipe that a thread writes, as a process would, and a connection of ours.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use super::{Ends, FIRST_COMES, Registry, Stream};
use crate::linux::conn::Conn;
use crate::stdcopy::Channel;

/// Three times what is kept for nobody.
const MUCH: usize = 3 << 20;

/// A "process" that prints `MUCH` bytes and then `end`, raw (as with a terminal), and what says it has printed them.
fn printing(registry: &Registry) -> (Arc<Stream>, Receiver<()>) {
    let (read, write) = rustix::pipe::pipe().unwrap();
    let ends = Ends {
        input: None,
        outputs: vec![(Channel::Stdout, read)],
        terminal: None,
    };
    let stream = Stream::start(registry, "t", "c", true, ends);
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut out = File::from(write);
        out.write_all(&vec![0; MUCH]).unwrap();
        out.write_all(b"end").unwrap();
        drop(out);
        let _ = tell.send(());
    });
    (stream, told)
}

/// Attaches on a thread of its own, as the agent does: it sends what is queued before it is back.
fn attached(stream: &Arc<Stream>) -> UnixStream {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let stream = stream.clone();
    std::thread::spawn(move || stream.attach(Conn::from_unix(theirs), b"").unwrap());
    ours
}

#[test]
fn what_is_printed_before_the_first_connection_waits_for_it() {
    let registry = Registry::default();
    let (stream, printed) = printing(&registry);
    assert!(
        printed.recv_timeout(FIRST_COMES / 4).is_err(),
        "the process is held back"
    );
    let mut all = Vec::new();
    attached(&stream).read_to_end(&mut all).unwrap();
    assert_eq!((all.len(), all.ends_with(b"end")), (MUCH + 3, true));
    assert_eq!(stream.held(), (0, 0));
}

#[test]
fn a_process_nobody_comes_for_runs_on() {
    let (stream, printed) = printing(&Registry::default());
    printed.recv_timeout(FIRST_COMES * 5).unwrap();
    let (held, dropped) = stream.held();
    assert!(dropped > 0 && held <= (1 << 20), "{held} {dropped}");
}

#[test]
fn an_engine_that_is_gone_ends_the_wait_for_the_first_connection() {
    for end in [Stream::detach] {
        let (stream, printed) = printing(&Registry::default());
        std::thread::sleep(FIRST_COMES / 10);
        let began = Instant::now();
        end(&stream);
        printed.recv_timeout(FIRST_COMES * 5).unwrap();
        assert!(began.elapsed() < FIRST_COMES / 2, "{:?}", began.elapsed());
    }
}
