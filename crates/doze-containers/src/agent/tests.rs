//! The real link against an agent on a fake helper's connections: what a session's opening line asks for, and that an
//! engine and an agent of different versions fall back to the frames of before windows.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // WHY: tests

use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_session::{FEATURE, Windows, windows_of};

use super::*;
use crate::framed::Framed;
use crate::testkit::within;

/// More than a window each way.
const BULK: usize = 1_000_000;

struct Fake {
    link: Arc<AgentLink>,
    /// The opening line of each session, as it came.
    lines: Receiver<String>,
    /// The connections the helper was told are done with.
    released: Receiver<u64>,
    dir: PathBuf,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn read_line(end: &UnixStream) -> String {
    let (mut line, mut byte) = (Vec::new(), [0u8; 1]);
    while !line.ends_with(b"\n") {
        if !matches!(doze_session::unix::read(end, &mut byte), Ok(1)) {
            return String::new();
        }
        line.push(byte[0]);
    }
    String::from_utf8(line).unwrap()
}

fn agents_hello() -> Vec<u8> {
    let mut hello = hello();
    hello.peer = "agent".to_owned();
    wire::encode(&hello).unwrap()
}

/// A link to an agent that names `features`. One with [`FEATURE`] heeds the windows a line asks for, as today's does;
/// one without does not know them.
fn linked(name: &str, features: &[&str]) -> Fake {
    linked_late(name, features, Duration::ZERO)
}

/// As [`linked`], with a helper that takes `late` for each connection after its first few.
fn linked_late(name: &str, features: &[&str], late: Duration) -> Fake {
    let dir = std::env::temp_dir().join(format!("dzlink-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = crate::handover::fake::helper_late(&dir, true, late);
    let features: Vec<String> = features.iter().map(|f| (*f).to_owned()).collect();
    let knows = features.iter().any(|f| f == FEATURE);
    let (tell, lines) = channel();
    let (guest, path) = (helper.guest, helper.path);
    std::thread::spawn(move || {
        // The first connection is the control connection.
        let control = guest.recv().unwrap();
        read_line(&control);
        let ready = Frame::Ready(Capabilities {
            kernel: "fake".into(),
            features,
            architectures: vec!["arm64".into()],
            cpus: 1,
            memory_bytes: 1 << 30,
        });
        (&control).write_all(&agents_hello()).unwrap();
        (&control)
            .write_all(&wire::encode(&ready).unwrap())
            .unwrap();
        for end in guest {
            let tell = tell.clone();
            std::thread::spawn(move || {
                loop {
                    let line = read_line(&end);
                    if line.is_empty() {
                        return;
                    }
                    let windows = windows_of(line.as_bytes()).filter(|_| knows);
                    let _ = tell.send(line.clone());
                    if serve(&end, &line, windows).is_none_or(|rest| !rest.is_empty()) {
                        return;
                    }
                }
            });
        }
    });
    let link = AgentLink::connect(Road::Vsock(&path), Duration::from_secs(10), channel().0);
    Fake {
        link: link.unwrap(),
        lines,
        released: helper.released,
        dir,
    }
}

/// One session as the agent serves it: a stream whose process, or a port whose program, sends back what it reads.
fn serve(end: &UnixStream, line: &str, windows: Option<Windows>) -> Option<Vec<u8>> {
    if doze_guest::link::stream_session(line.as_bytes()).is_some() {
        let (local, handler) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let mut from = doze_session::unix::Waited(handler.try_clone().unwrap());
            (&handler).write_all(&agents_hello()).unwrap();
            let _ = io::copy(&mut from, &mut &handler);
            let _ = handler.shutdown(Shutdown::Write);
        });
        return doze_guest::session::relay(end, &[], windows, &local);
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let program = listener.accept().unwrap().0;
    std::thread::spawn(move || {
        let _ = io::copy(&mut &program, &mut &program);
        let _ = program.shutdown(Shutdown::Write);
    });
    doze_guest::portsession::carry(end, &ours, &[], windows)
}

/// Sends [`BULK`] bytes and their end, and reads them back; `answered` runs once the sending has begun, before the reading
/// (a port's answer comes with its program's first bytes).
fn echoed(mut stream: Box<dyn Duplex>, answered: impl FnOnce() + Send + 'static) {
    within("the echo", move || {
        let mut to = stream.split().unwrap();
        let sent: Vec<u8> = (0..BULK).map(|i| (i % 251) as u8).collect();
        let copy = sent.clone();
        let writer = std::thread::spawn(move || {
            to.write_all(&copy).unwrap();
            to.close_write();
        });
        answered();
        let mut back = Vec::new();
        stream.read_to_end(&mut back).unwrap();
        writer.join().unwrap();
        assert!(back == sent, "{} bytes came back", back.len());
    });
}

/// A stream and a published port over the link: both carry their bytes, and their lines are given.
fn both(fake: &Fake) -> [String; 2] {
    let ticket = StreamTicket("t".to_owned());
    echoed(fake.link.open_stream(&ticket).unwrap(), || {});
    let stream = fake.lines.recv().unwrap();
    let (session, windows) = fake.link.dial_port("web", 80, b"", 0).unwrap();
    let port = Framed::port(session, windows, 0);
    echoed(port.split().unwrap(), move || {
        let answer = port.answer(doze_containers_proto::guest::DIAL_CONNECTED);
        assert_eq!(answer.unwrap(), None);
    });
    [stream, fake.lines.recv().unwrap()]
}

#[test]
fn an_agent_that_knows_windows_is_asked_for_them() {
    let fake = linked("new", &["data-disk", FEATURE]);
    for line in both(&fake) {
        assert!(
            line.ends_with(",\"window\":262144,\"first\":4096}\n"),
            "{line}"
        );
    }
    assert!(fake.released.try_recv().is_err(), "both ended whole");
}

/// A VM an older engine left running.
#[test]
fn an_agent_from_before_windows_is_asked_for_none_and_served_the_frames_of_before() {
    let fake = linked("old", &["data-disk"]);
    for line in both(&fake) {
        assert!(!line.contains("\"window\"") && !line.contains("\"first\""));
    }
    assert!(fake.released.try_recv().is_err(), "both ended whole");
}

/// An older engine with today's agent: its lines ask for no windows, and what comes back is frames and their end, with
/// no word that engine does not know.
#[test]
fn an_engine_from_before_windows_gets_the_frames_of_before() {
    let stream = Hello {
        stream: Some(StreamTicket("t".to_owned())),
        ..hello()
    };
    let port = PortDial {
        container: "web".to_owned(),
        port: 80,
        wait_ms: 0,
    };
    let lines = [
        (wire::encode(&stream).unwrap(), agents_hello()),
        (
            wire::encode(&port).unwrap(),
            vec![doze_containers_proto::guest::DIAL_CONNECTED],
        ),
    ];
    for (n, (line, first)) in lines.into_iter().enumerate() {
        let (engine, agent) = UnixStream::pair().unwrap();
        let served = std::thread::spawn(move || {
            let line = read_line(&agent);
            serve(&agent, &line, windows_of(line.as_bytes()))
        });
        let mut sent = line;
        for piece in vec![5u8; BULK].chunks(100_000) {
            push_frame(&mut sent, piece);
        }
        push_frame(&mut sent, &[]);
        let writer = engine.try_clone().unwrap();
        let written = std::thread::spawn(move || (&writer).write_all(&sent));
        let mut got = Vec::new();
        within("the old engine's session", move || {
            if n == 1 {
                let mut answer = [0u8; 1];
                (&engine).read_exact(&mut answer).unwrap();
                got.extend_from_slice(&answer);
            }
            let (mut frames, mut chunk) = (Deframer::new(), vec![0u8; 65_536]);
            while !frames.ended() {
                let read = (&engine).read(&mut chunk).unwrap();
                assert!(read > 0, "ended before the end frame");
                let used = frames.feed(&chunk[..read], |p| {
                    got.extend_from_slice(p);
                    Ok::<(), ()>(())
                });
                assert_eq!(used.unwrap().unwrap(), read, "nothing after the end");
            }
            assert!(got.starts_with(&first));
            assert_eq!(got.len(), first.len() + BULK);
        });
        written.join().unwrap().unwrap();
        assert_eq!(served.join().unwrap(), Some(Vec::new()));
    }
}

/// A published port's connection waits for one to the agent when none is idle: not so short that it takes the road by the
/// VM's address when the helper is only busy, and not for ever.
#[test]
fn a_ports_connection_waits_a_second_for_one_to_the_agent() {
    let late = |late| {
        let fake = linked_late(&format!("late-{late:?}"), &[FEATURE], late);
        // Those made ahead, all in use.
        let dial = || fake.link.dial_port("web", 80, b"", 0);
        let ready: Vec<_> = (0..crate::handover::LOW).map(|_| dial().unwrap()).collect();
        let began = std::time::Instant::now();
        let came = dial().is_some();
        drop(ready);
        (came, began.elapsed())
    };
    let (came, waited) = late(Duration::from_millis(600));
    assert!(came, "one that comes after {waited:?} is taken");
    let (came, waited) = late(Duration::from_secs(20));
    assert!(!came);
    let second = Duration::from_millis(900)..Duration::from_secs(5);
    assert!(second.contains(&waited), "{waited:?}");
}
