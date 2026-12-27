#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // WHY: tests

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;

use doze_containers_proto::guest::DIAL_CONNECTED;
use doze_session::{Framed, Windows};

use super::carry;

/// A program's end of a connection and the agent's.
fn container() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (listener.accept().unwrap().0, ours)
}

/// Requests one after another on a connection, with windows and without: the answer comes in one write with its end, and
/// what follows the session is the next one's.
#[test]
fn a_request_is_answered_and_the_connection_carries_the_next() {
    for windows in [None, Some(Windows::ASKED)] {
        let (wire, engine) = UnixStream::pair().unwrap();
        for _ in 0..3 {
            let (mut program, theirs) = container();
            let wire = wire.try_clone().unwrap();
            let served =
                std::thread::spawn(move || carry(&wire, &theirs, b"\0\0\0\x02hi", windows));
            let room = windows.map(Windows::at_the_engine);
            let ours = Framed::new(&engine, &[], room)
                .having_sent(2)
                .awaiting_answer();
            ours.close_write();
            let mut asked = Vec::new();
            program.read_to_end(&mut asked).unwrap();
            assert_eq!(asked, b"hi");
            program.write_all(b"pong").unwrap();
            program.shutdown(Shutdown::Write).unwrap();
            assert_eq!(ours.answer(DIAL_CONNECTED).unwrap(), None);
            let (mut got, mut chunk) = (Vec::new(), [0u8; 64]);
            while let Ok(n @ 1..) = ours.read(&mut chunk) {
                got.extend_from_slice(&chunk[..n]);
            }
            assert_eq!(got, b"pong");
            assert_eq!(ours.finish(), Some(Vec::new()));
            assert_eq!(served.join().unwrap(), Some(Vec::new()));
        }
    }
}

/// What a program sends to a client that does not read stays within the first window, answer byte aside.
#[test]
fn a_client_that_does_not_read_holds_back_its_program_only() {
    let (wire, engine) = UnixStream::pair().unwrap();
    let (mut program, theirs) = container();
    let served = std::thread::spawn(move || carry(&wire, &theirs, &[], Some(Windows::ASKED)));
    let loud = std::thread::spawn(move || while program.write_all(&[7; 50_000]).is_ok() {});
    std::thread::sleep(std::time::Duration::from_millis(300));
    let waiting = {
        let mut look = vec![0u8; 1 << 20];
        let flags = rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT;
        rustix::net::recv(&engine, &mut look, flags).unwrap().0
    };
    assert!(waiting > 1000, "{waiting}: it sends what it may");
    assert!(waiting <= 1 + doze_session::FIRST as usize, "{waiting}");
    drop(engine);
    assert_eq!(served.join().unwrap(), None);
    loud.join().unwrap();
}
