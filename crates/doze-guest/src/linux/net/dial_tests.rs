//! Dials that wait for a port, and what ends the wait: the container's end, the policy, the engine.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::PortDial;
use doze_containers_proto::{StreamTicket, wire};
use doze_runspec::net::Policy;

use super::dial::Dials;
use super::dialport::{Streams, serve};
use crate::linux::conn::Conn;
use crate::runtime::Carries;

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// The bound of each wait here: far more than the test may take.
const BOUND: u64 = 60_000;

/// A port nobody listens on.
fn free() -> u16 {
    let bound = TcpListener::bind((LOCAL, 0)).unwrap();
    bound.local_addr().unwrap().port()
}

/// Whatever takes the address next: it must never be connected to.
fn another_takes(port: u16) {
    let listener = TcpListener::bind((LOCAL, port)).unwrap();
    listener.set_nonblocking(true).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(listener.accept().is_err(), "it was connected to");
}

/// The policy that names `container` at this machine's own address.
fn naming(container: &str) -> Policy {
    let mut policy = Policy::default();
    policy.named.push(doze_runspec::net::Named {
        container: container.to_owned(),
        container_ip: LOCAL,
    });
    policy
}

/// A session on the dial port that waits for `port` of `c`, with a request sent early: the engine's end of it, and the
/// thread that serves it.
fn session(dials: &Dials, port: u16) -> (UnixStream, std::thread::JoinHandle<()>) {
    dials.publish(&naming("c"));
    let (mut engine, agent) = UnixStream::pair().unwrap();
    let asked = PortDial {
        container: "c".to_owned(),
        port,
        wait_ms: BOUND,
    };
    engine.write_all(&wire::encode(&asked).unwrap()).unwrap();
    engine.write_all(b"\x00\x00\x00\x06secret").unwrap();
    let dials = dials.clone();
    let served = std::thread::spawn(move || {
        let streams = Arc::new(Streams {
            paired: Box::new(|_, _| {}),
            direct: Box::new(|_, _, _| false),
        });
        serve(Conn::from_unix(agent), &dials, &streams);
    });
    std::thread::sleep(Duration::from_millis(150));
    assert!(!served.is_finished(), "it waits");
    (engine, served)
}

fn soon(what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(5), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_session_ends_when_the_policy_no_longer_publishes_what_it_waits_for() {
    let (dials, port) = (Dials::default(), free());
    let (mut engine, served) = session(&dials, port);
    dials.publish(&Policy::default());
    soon("the session ended", || served.is_finished());
    let mut said = String::new();
    engine.read_to_string(&mut said).unwrap();
    assert!(said.contains("given up"), "{said}");
    another_takes(port);
}

#[test]
fn a_session_ends_with_its_container_though_the_policy_still_names_it() {
    let (dials, port) = (Dials::default(), free());
    let (_engine, served) = session(&dials, port);
    dials.ended("c");
    soon("the session ended", || served.is_finished());
    another_takes(port);
}

#[test]
fn a_session_ends_when_the_engine_closes_it() {
    let (dials, port) = (Dials::default(), free());
    let (engine, served) = session(&dials, port);
    drop(engine);
    soon("the session ended", || served.is_finished());
    another_takes(port);
}

#[test]
fn a_dial_under_a_ticket_ends_with_its_container_and_with_no_other() {
    let (dials, port) = (Dials::default(), free());
    let to = SocketAddr::new(LOCAL, port);
    for (ticket, carries) in [
        ("tcp", Carries::TcpWithin(BOUND)),
        ("udp", Carries::UdpWithin(BOUND, std::process::id())),
    ] {
        dials.dial(("c", to), ticket, carries).unwrap();
        let (mut engine, agent) = UnixStream::pair().unwrap();
        let theirs = dials.clone();
        let served =
            std::thread::spawn(move || theirs.serve(ticket, &Conn::from_unix(agent), b"hello"));
        dials.ended("another");
        std::thread::sleep(Duration::from_millis(150));
        assert!(!served.is_finished(), "{ticket}: it waits");
        dials.ended("c");
        soon("the dial ended", || served.is_finished());
        let mut said = String::new();
        engine.read_to_string(&mut said).unwrap();
        assert!(said.contains("given up"), "{ticket}: {said}");
    }
    another_takes(port);
}

#[test]
fn a_dial_under_a_ticket_ends_when_the_engine_leaves_and_not_when_it_is_done_writing() {
    let (dials, port) = (Dials::default(), free());
    let to = SocketAddr::new(LOCAL, port);
    let waiting = |ticket: &'static str| {
        dials
            .dial(("c", to), ticket, Carries::TcpWithin(BOUND))
            .unwrap();
        let (engine, agent) = UnixStream::pair().unwrap();
        let theirs = dials.clone();
        let served = std::thread::spawn(move || theirs.serve(ticket, &Conn::from_unix(agent), b""));
        (engine, served)
    };
    let (engine, left) = waiting("left");
    drop(engine);
    soon("the dial ended", || left.is_finished());

    let (mut engine, served) = waiting("half");
    engine.write_all(b"request").unwrap();
    engine.shutdown(std::net::Shutdown::Write).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert!(!served.is_finished(), "its client sent all it had");
    let listener = TcpListener::bind(to).unwrap();
    let mut got = String::new();
    let (mut server, _) = listener.accept().unwrap();
    server.read_to_string(&mut got).unwrap();
    assert_eq!(got, "request");
}

#[test]
fn a_udp_dial_is_made_once_the_port_is_bound() {
    let dials = Dials::default();
    let bound = UdpSocket::bind((LOCAL, 0)).unwrap();
    let carries = Carries::UdpWithin(BOUND, std::process::id());
    let ticket = StreamTicket("bound".to_owned());
    dials
        .dial(("c", bound.local_addr().unwrap()), &ticket.0, carries)
        .unwrap();
    let (engine, agent) = UnixStream::pair().unwrap();
    let theirs = dials.clone();
    let served = std::thread::spawn(move || theirs.serve(&ticket.0, &Conn::from_unix(agent), b"!"));
    let mut greeting = [0u8; 1];
    (&engine).read_exact(&mut greeting).unwrap();
    drop(engine);
    soon("the session ended", || served.is_finished());
}
