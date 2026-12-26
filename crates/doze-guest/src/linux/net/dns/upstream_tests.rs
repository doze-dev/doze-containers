//! Root tests of the resolvers a container names (`--dns`), on a real kernel (`guest-boot/test-linux.sh`): asked in
//! order, over UDP and TCP, from the container's own namespace when they are on its loopback.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsFd;
use std::time::Duration;

use doze_runspec::net::DnsView;

use super::Server;
use crate::linux::net::hostloop_tests::{cleanup, container};
use crate::linux::net::inside;

/// A question for the address of `a.test`, under id 7.
const ASKED: &[u8] =
    b"\x00\x07\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x01a\x04test\x00\x00\x01\x00\x01";
const REFUSING: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const ANSWERING: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);

/// The reply of the server at `at`: a refusal, or 10.9.9.9.
fn reply(at: Ipv4Addr, question: &[u8]) -> Vec<u8> {
    let mut out = question.to_vec();
    out[2] = 0x81;
    out[3] = 0x80;
    if at == REFUSING {
        out[3] |= 5;
        return out;
    }
    out[7] = 1;
    out.extend_from_slice(b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x3c\x00\x04\x0a\x09\x09\x09");
    out
}

/// A DNS server on `at`, in the calling thread's namespace, for one question over each of UDP and TCP.
fn serve(at: Ipv4Addr) -> std::io::Result<()> {
    let (udp, tcp) = (UdpSocket::bind((at, 53))?, TcpListener::bind((at, 53))?);
    std::thread::spawn(move || {
        let mut buffer = [0u8; 512];
        let (read, from) = udp.recv_from(&mut buffer).unwrap();
        udp.send_to(&reply(at, &buffer[..read]), from).unwrap();
    });
    std::thread::spawn(move || {
        let (mut stream, _) = tcp.accept().unwrap();
        let mut length = [0u8; 2];
        stream.read_exact(&mut length).unwrap();
        let mut question = vec![0u8; usize::from(u16::from_be_bytes(length))];
        stream.read_exact(&mut question).unwrap();
        let reply = reply(at, &question);
        let length = u16::try_from(reply.len()).unwrap().to_be_bytes();
        stream.write_all(&[&length[..], &reply].concat()).unwrap();
    });
    Ok(())
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn a_resolver_that_refuses_is_passed_over_and_one_on_loopback_is_the_containers_own() {
    let netns = container();
    let view = DnsView {
        upstream: vec![IpAddr::from(REFUSING), IpAddr::from(ANSWERING)],
        forward: true,
        ..DnsView::default()
    };
    inside(netns.as_fd(), || {
        serve(REFUSING)?;
        serve(ANSWERING)
    })
    .unwrap();
    let server = Server::start(
        netns.as_fd(),
        view,
        crate::linux::uplink::Shared::default(),
        &[],
    );
    let wait = Some(Duration::from_secs(6));
    let over_udp = inside(netns.as_fd(), || {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.set_read_timeout(wait)?;
        socket.send_to(ASKED, (Ipv4Addr::new(127, 0, 0, 11), 53))?;
        let mut buffer = [0u8; 512];
        let read = socket.recv(&mut buffer)?;
        Ok(buffer[..read].to_vec())
    });
    let over_tcp = inside(netns.as_fd(), || {
        let mut stream = TcpStream::connect((Ipv4Addr::new(127, 0, 0, 11), 53))?;
        stream.set_read_timeout(wait)?;
        let length = u16::try_from(ASKED.len()).unwrap().to_be_bytes();
        stream.write_all(&[&length[..], ASKED].concat())?;
        let mut length = [0u8; 2];
        stream.read_exact(&mut length)?;
        let mut answer = vec![0u8; usize::from(u16::from_be_bytes(length))];
        stream.read_exact(&mut answer)?;
        Ok(answer)
    });
    drop(server);
    cleanup();
    let right = reply(ANSWERING, ASKED);
    assert_eq!(over_udp.unwrap(), right);
    assert_eq!(over_tcp.unwrap(), right);
}
