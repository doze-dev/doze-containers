//! Root tests of the UDP road to the Mac (`hostloop_udp`, decision 0026), on a real kernel
//! (`guest-boot/test-linux.sh`, or as root in the Lima VM with `--include-ignored --test-threads=1`).
//!
//! The stand-in container is `hostloop_tests`'s: a namespace whose router is 10.99.0.1. With no vsock transport
//! there is no helper, so what is checked is the guest's half: the rules, where each datagram was going (the
//! mark), the answer from the address it was sent to, the port unreachable, and a session the helper does not carry
//! ending cleanly. The helper's half is checked on a real Mac (names-e2e 9a to 9e).

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::os::fd::AsFd;
use std::time::Duration;

use super::super::dns::sockets::{Space, open_sockets};
use super::super::hostloop_tests::{MAC, cleanup, container};
use super::super::inside;
use super::*;
use crate::nft::{Action, Chain, Family, Hook, Match, Rule, Ruleset};

const ZONE: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(198, 19, 83, 116), 9000);

/// One datagram on `socket`, with where the rules said it was going and where `IP_RECVORIGDSTADDR` says.
fn receive(socket: &UdpSocket) -> (Vec<u8>, SocketAddrV4, Option<u32>, Option<SocketAddrV4>) {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (mut buffer, mut control) = ([0u8; 2048], [0u8; 128]);
    let got = crate::sys::recv_with_control(socket.as_fd(), &mut buffer, &mut control).unwrap();
    let control = &control[..got.control];
    (
        buffer[..got.length].to_vec(),
        got.from.unwrap(),
        udproad::mark_of(control),
        udproad::original_of(control),
    )
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn ip_recvorigdstaddr_gives_the_rewritten_destination_not_the_original() {
    // The reachability note's first idea: a plain DNAT to the listener, and `IP_RECVORIGDSTADDR` to read where
    // each datagram was going. The kernel fills that message from the packet's header, which the DNAT rewrote.
    let netns = container();
    let socket = inside(netns.as_fd(), || {
        let socket = UdpSocket::bind((ADDRESS, 0))?;
        crate::sys::socket_option(socket.as_fd(), libc::SOL_IP, libc::IP_RECVORIGDSTADDR, 1)?;
        let port = socket.local_addr()?.port();
        let ruleset = Ruleset {
            table: crate::nft::TABLE,
            ipv4_only: false,
            uplink: String::new(),
            sets: Vec::new(),
            chains: vec![Chain {
                name: "proof",
                nat: true,
                hook: Hook::Output,
                priority: -100,
                accept: true,
                rules: vec![Rule {
                    matches: vec![Match::Family(Family::V4), Match::L4(17)],
                    action: Action::Dnat(ADDRESS.into(), port),
                }],
            }],
            isolated_bridges: Vec::new(),
            routes: Vec::new(),
        };
        crate::linux::nftsend::apply(&crate::nft::batch(&ruleset, 1))
            .map_err(|e| std::io::Error::other(e.message))?;
        let client = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        client.send_to(b"proof", SocketAddr::V4(ZONE))?;
        Ok(socket)
    })
    .unwrap();
    let (data, _, _, original) = receive(&socket);
    let listener = SocketAddrV4::new(ADDRESS, socket.local_addr().unwrap().port());
    cleanup();
    assert_eq!(data, b"proof");
    eprintln!("IP_ORIGDSTADDR said {original:?}; the datagram was sent to {ZONE}");
    assert_eq!(
        original,
        Some(listener),
        "IP_RECVORIGDSTADDR gave the destination before the rewrite: decision 0026 can use it"
    );
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn udp_to_the_mac_and_the_zone_keeps_its_destination_in_each_datagrams_mark() {
    let netns = container();
    let opened = inside(netns.as_fd(), || {
        open_sockets(&[], Some(MAC), Space::Container)
    })
    .unwrap();
    let road = opened.host_udp.unwrap();
    let mac = SocketAddrV4::new(MAC, 4242);
    // Two clients, each connected: each hears only from the address it sent to.
    let clients = inside(netns.as_fd(), || {
        let (to_mac, to_zone) = (
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?,
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?,
        );
        to_mac.connect(mac)?;
        to_zone.connect(ZONE)?;
        for socket in [&to_mac, &to_zone] {
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        }
        to_mac.send(b"one")?;
        to_zone.send(b"two")?;
        // The connection's later datagrams pass no translation rule: they carry the mark all the same.
        to_mac.send(b"three")?;
        Ok((to_mac, to_zone))
    })
    .unwrap();
    let mut seen = Vec::new();
    for _ in 0..3 {
        let (data, from, mark, _) = receive(&road.socket);
        seen.push((data, mark.and_then(udproad::destination)));
        // The answer goes back from 127.0.0.11, and the client hears it from where it sent.
        road.socket.send_to(b"back", from).unwrap();
    }
    let mut heard = [0u8; 16];
    let answers = (
        clients.0.recv(&mut heard).map(|n| heard[..n].to_vec()),
        clients.1.recv(&mut heard).map(|n| heard[..n].to_vec()),
    );
    cleanup();
    let loopback = Some(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 4242));
    assert_eq!(seen[0], (b"one".to_vec(), loopback));
    assert_eq!(seen[1], (b"two".to_vec(), Some(ZONE)));
    assert_eq!(seen[2], (b"three".to_vec(), loopback));
    assert_eq!(answers.0.unwrap(), b"back");
    assert_eq!(answers.1.unwrap(), b"back");
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn a_refusal_reaches_the_containers_client_as_connection_refused() {
    let netns = container();
    let opened = inside(netns.as_fd(), || {
        open_sockets(&[], Some(MAC), Space::Container)
    })
    .unwrap();
    let road = opened.host_udp.unwrap();
    let client = inside(netns.as_fd(), || {
        let client = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        client.connect(ZONE)?;
        client.set_read_timeout(Some(Duration::from_secs(5)))?;
        client.send(b"anyone?")?;
        Ok(client)
    })
    .unwrap();
    let (_, from, _, _) = receive(&road.socket);
    let refusal = udproad::port_unreachable(from, road.at, 0);
    let to = SocketAddrV4::new(*from.ip(), 0);
    rustix::net::sendto(&*road.icmp, &refusal, SendFlags::empty(), &to).unwrap();
    let began = Instant::now();
    let read = client.recv(&mut [0u8; 16]);
    cleanup();
    let error = read.unwrap_err();
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::ConnectionRefused,
        "{error}"
    );
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn with_no_helper_to_carry_it_a_session_ends_cleanly_and_is_not_asked_again() {
    // No vsock transport here: as an older helper's refusal, the helper does not carry the session.
    let netns = container();
    let opened = inside(netns.as_fd(), || {
        open_sockets(&[], Some(MAC), Space::Container)
    })
    .unwrap();
    let road = opened.host_udp.unwrap();
    let (stop_read, stop_write) =
        rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
    road.serve(stop_read).unwrap();
    let sent = inside(netns.as_fd(), || {
        let client = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        client.connect(ZONE)?;
        for _ in 0..200 {
            client.send(b"x")?;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    });
    // Where the kernel has a vsock transport (a CI runner is a VM), the connect to the host may take seconds to fail.
    for _ in 0..200 {
        if SAID_REFUSED.load(Ordering::Relaxed) && LIVE.load(Ordering::SeqCst) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let live = LIVE.load(Ordering::SeqCst);
    let asked = ASKED.load(Ordering::Relaxed);
    drop(stop_write);
    cleanup();
    sent.unwrap();
    assert!(
        SAID_REFUSED.load(Ordering::Relaxed),
        "the refusal was not said"
    );
    assert_eq!(live, 0, "a refused session stayed");
    assert_eq!(asked, 1, "the helper was asked again for a refused session");
}
