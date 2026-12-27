//! The dial port's sessions, against a fake helper and a fake agent's end.

use super::carry_session;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_containers_proto::guest::{DIAL_CONNECTED, Frame, PortDial};
use doze_containers_proto::wire;

/// A client connection as the daemon's listener has it, and the client's own end.
fn client() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
    let at = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let ours = TcpStream::connect(at).unwrap_or_else(|e| panic!("{e}"));
    let (accepted, _) = listener.accept().unwrap_or_else(|e| panic!("{e}"));
    // The client's reads give up after 10 s: a test fails, it does not hang.
    ours.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap_or_else(|e| panic!("{e}"));
    (accepted, ours)
}

/// The agent's side of one session, as the protocol says: its line, the engine's frames to their end, then
/// `answer` (the answer byte and the reply's frames, or a refusal). Gives the line and what the client sent.
#[allow(clippy::unwrap_used)] // WHY: a test
fn agent_session(guest: &mut UnixStream, answer: &[u8]) -> (PortDial, Vec<u8>) {
    let mut held = Vec::new();
    let mut byte = [0u8; 1];
    while !held.ends_with(b"\n") {
        guest.read_exact(&mut byte).unwrap();
        held.push(byte[0]);
    }
    let line: PortDial = wire::decode(&held[..held.len() - 1]).unwrap();
    let mut frames = Deframer::new();
    let mut sent = Vec::new();
    let mut chunk = [0u8; 7];
    while !frames.ended() {
        let n = guest.read(&mut chunk).unwrap();
        assert!(n > 0, "the engine's frames ended without their end frame");
        let used = frames
            .feed(&chunk[..n], |p| -> Result<(), ()> {
                sent.extend_from_slice(p);
                Ok(())
            })
            .unwrap()
            .unwrap();
        assert_eq!(used, n, "nothing after the end frame before the reply");
    }
    guest
        .write_all(answer)
        .unwrap_or_else(|e| panic!("the engine's end is gone before the answer: {e}"));
    (line, sent)
}

fn opening(session: &crate::handover::Handed, port: u16, first: &[u8]) {
    let mut line = wire::encode(&PortDial {
        container: "web".into(),
        port,
        wait_ms: 0,
    })
    .unwrap_or_default();
    if !first.is_empty() {
        push_frame(&mut line, first);
    }
    let _ = session.stream().write_all(&line);
}

#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_session_carries_both_ways_ends_with_the_end_frames_and_its_connection_carries_the_next() {
    let dir = std::env::temp_dir().join(format!("dzc-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = crate::handover::fake::helper(&dir, true);
    let handover = crate::handover::Handover::open(&helper.path, 10_242).unwrap();
    let mut guests = Vec::new();
    let mut reply = vec![DIAL_CONNECTED];
    push_frame(&mut reply, b"HTTP/1.0 200 OK\r\n\r\n");
    push_frame(&mut reply, b"hello");
    push_frame(&mut reply, b"");
    for _ in 0..3 {
        let (accepted, mut user) = client();
        let session = handover.take(Duration::from_secs(5)).unwrap();
        // The first bytes go with the line; the rest, and the client's half-close, as frames after it.
        opening(&session, 80, b"GET / HTTP/1.0\r\n");
        user.write_all(b"\r\n").unwrap();
        user.shutdown(Shutdown::Write).unwrap();
        let carried = std::thread::spawn(move || {
            carry_session(&accepted, (session, None), 16, (&|| {}, &|| {}))
        });
        // Whichever guest end it is (the first round's is used again after: it ended whole).
        let mut guest = with_line(&mut guests, &helper.guest);
        let (line, sent) = agent_session(&mut guest, &reply);
        assert_eq!((line.container.as_str(), line.port), ("web", 80));
        assert_eq!(sent, b"GET / HTTP/1.0\r\n\r\n");
        let mut got = Vec::new();
        user.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"HTTP/1.0 200 OK\r\n\r\nhello");
        crate::testkit::joined(carried, "the carried session").unwrap();
    }
    assert!(
        helper.released.try_recv().is_err(),
        "whole sessions keep their connection"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_refused_session_is_the_agents_fault_and_its_connection_is_closed() {
    let dir = std::env::temp_dir().join(format!("dzc-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = crate::handover::fake::helper(&dir, true);
    let handover = crate::handover::Handover::open(&helper.path, 10_242).unwrap();
    let (accepted, mut user) = client();
    let session = handover.take(Duration::from_secs(5)).unwrap();
    opening(&session, 81, b"");
    user.shutdown(Shutdown::Write).unwrap();
    let carried =
        std::thread::spawn(move || carry_session(&accepted, (session, None), 0, (&|| {}, &|| {})));
    let refusal = wire::encode(&Frame::Err {
        id: 0,
        fault: doze_containers_proto::Fault::new(
            doze_containers_proto::ErrorCode::NotFound,
            "port 81 of web is not published",
        ),
    })
    .unwrap();
    let mut guests = Vec::new();
    let mut guest = with_line(&mut guests, &helper.guest);
    let (line, _) = agent_session(&mut guest, &refusal);
    assert_eq!(line.port, 81);
    let fault = crate::testkit::joined(carried, "the refused session").unwrap_err();
    assert_eq!(fault.message, "port 81 of web is not published");
    let mut got = Vec::new();
    let _ = user.read_to_end(&mut got);
    assert!(got.is_empty());
    // Not given back: the helper hears that it is done with.
    assert!(helper.released.recv_timeout(Duration::from_secs(5)).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The guest's end of a connection, each read of it after a wait in `poll`: macOS now and then leaves a plain read asleep
/// when the other end is shut (`readable`; about 1 run in 50 of the test below on a busy Mac). The real agent is on Linux.
struct Guest(UnixStream);

impl doze_session::Wire for Guest {
    fn read(&self, buffer: &mut [u8]) -> std::io::Result<usize> {
        crate::readable::before_read(&self.0);
        doze_session::Wire::read(&self.0, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> std::io::Result<()> {
        doze_session::Wire::write_all(&self.0, bytes)
    }
    fn close(&self) {
        doze_session::Wire::close(&self.0);
    }
}

/// A client that reads nothing of an endless answer: the session's connection is read empty all the same (while it is full
/// the framework stops the whole VM), and the program is held back. Then the client reads on, and leaves.
#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_client_that_does_not_read_leaves_the_connection_empty() {
    let dir = std::env::temp_dir().join(format!("dzc-unread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = crate::handover::fake::helper(&dir, true);
    let handover = crate::handover::Handover::open(&helper.path, 10_242).unwrap();
    let windows = Some(doze_session::Windows::ASKED);
    let (accepted, mut user) = client();
    let session = handover.take(Duration::from_secs(5)).unwrap();
    let look = session.stream().try_clone().unwrap();
    opening(&session, 80, b"");
    let carried = std::thread::spawn(move || {
        carry_session(&accepted, (session, windows), 0, (&|| {}, &|| {}))
    });
    let mut guest = with_line(&mut Vec::new(), &helper.guest);
    let mut byte = [0u8; 1];
    while byte != *b"\n" {
        guest.read_exact(&mut byte).unwrap();
    }
    guest.set_read_timeout(None).unwrap();
    // The room the guest has for a session: what the window allows is written without waiting (macOS does not wake a
    // writer that waits on a full socket when the other end is shut down).
    rustix::net::sockopt::set_socket_recv_buffer_size(&look, 1 << 19).unwrap();
    rustix::net::sockopt::set_socket_send_buffer_size(&guest, 1 << 19).unwrap();
    let (mut program, theirs) = client();
    let agent = std::thread::spawn(move || {
        doze_guest::portsession::carry(&Guest(guest), &theirs, &[], windows)
    });
    let loud = std::thread::spawn(move || {
        let mut sent = 0;
        while let Ok(n) = program.write(&[7; 50_000]) {
            sent += n;
        }
        sent
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(rustix::io::ioctl_fionread(&look).unwrap(), 0);
    assert!(!loud.is_finished(), "the program is held back");
    user.read_exact(&mut vec![0u8; 5_000_000]).unwrap();
    drop(user);
    let _ = crate::testkit::joined(carried, "the carried session");
    assert_eq!(crate::testkit::joined(agent, "the agent's side"), None);
    assert!(crate::testkit::joined(loud, "the program") > 5_000_000);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The guest end that has a line to read, of those the helper has made (kept in `ends`: a guest end
/// dropped would close an idle connection of the pool), for up to 5 s.
fn with_line(
    ends: &mut Vec<UnixStream>,
    more: &std::sync::mpsc::Receiver<UnixStream>,
) -> UnixStream {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        while let Ok(end) = more.try_recv() {
            ends.push(end);
        }
        for end in ends.iter() {
            let mut probe = [0u8; 1];
            let _ = end.set_nonblocking(true);
            let ready = matches!(end.peek_ready(&mut probe), Ok(1));
            let _ = end.set_nonblocking(false);
            if ready {
                let end = end.try_clone().unwrap_or_else(|e| panic!("{e}"));
                end.set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap_or_else(|e| panic!("{e}"));
                return end;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no guest end has a line");
}

trait PeekReady {
    fn peek_ready(self, buffer: &mut [u8]) -> std::io::Result<usize>;
}
impl PeekReady for &UnixStream {
    fn peek_ready(self, buffer: &mut [u8]) -> std::io::Result<usize> {
        rustix::net::recv(self, buffer, rustix::net::RecvFlags::PEEK)
            .map(|(n, _)| n)
            .map_err(std::io::Error::from)
    }
}

/// A client uploads into a program that does not read, and is gone. Its connection's threads end, though nothing of ours
/// reads the client while the upload is stuck.
#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_client_that_leaves_a_stuck_upload_is_noticed() {
    let dir = std::env::temp_dir().join(format!("dzc-left-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = crate::handover::fake::helper(&dir, true);
    let handover = crate::handover::Handover::open(&helper.path, 10_242).unwrap();
    let windows = Some(doze_session::Windows::ASKED);
    let (accepted, user) = client();
    let session = handover.take(Duration::from_secs(5)).unwrap();
    opening(&session, 80, b"");
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = carry_session(&accepted, (session, windows), 0, (&|| {}, &|| {}));
        let _ = tell.send(());
    });
    // The agent takes what the window allows off the connection, and says of none of it that the program took it.
    let mut guest = with_line(&mut Vec::new(), &helper.guest);
    guest.write_all(&[DIAL_CONNECTED]).unwrap();
    guest.set_read_timeout(None).unwrap();
    std::thread::spawn(move || {
        crate::readable::before_read(&guest);
        while matches!(guest.read(&mut [0; 65_536]), Ok(n) if n > 0) {
            crate::readable::before_read(&guest);
        }
    });
    user.set_write_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    while (&user).write(&[7; 65_536]).is_ok() {}
    assert!(
        told.recv_timeout(Duration::from_millis(500)).is_err(),
        "it waits"
    );
    socket2::SockRef::from(&user)
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(user);
    told.recv_timeout(Duration::from_secs(5)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
