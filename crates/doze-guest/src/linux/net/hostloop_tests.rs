//! Root tests of the road from a container to the Mac (`hostloop`), on a real kernel (`guest-boot/test-linux.sh`
//! runs them with `--include-ignored`, as root, in a privileged container with `ip`).
//!
//! A network namespace stands for a container: a dummy interface with 10.99.0.2/24 and a default route through
//! 10.99.0.1, which stands for the Mac (the router). The test's own namespace stands for the VM's: 10.99.0.1 is an
//! address of its loopback there, and a server on it stands for one on the Mac's bridge address. With no vsock
//! transport there is no helper to ask, so what is checked is the guest's half: the rule in the container's
//! namespace, the listener, the original destination, and the road through the VM's NAT that a refusal (or no
//! helper) takes, half-close included. The helper's half was checked on a real Mac (STATUS.md).

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsFd;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::dns::sockets::open_sockets;
use super::{hostloop, inside};

const MAC: Ipv4Addr = Ipv4Addr::new(10, 99, 0, 1);
const NETNS: &str = "doze-hostloop-test";

fn ip(args: &str) {
    let status = Command::new("ip").args(args.split(' ')).status().unwrap();
    assert!(status.success(), "ip {args}");
}

/// `ip` for what may not be there to undo: nothing said.
fn quiet(args: &[&str]) -> bool {
    Command::new("ip")
        .args(args)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The stand-in container's namespace, made afresh, and the Mac's address on the test's own loopback.
fn container() -> File {
    let _ = quiet(&["netns", "del", NETNS]);
    let _ = quiet(&["addr", "del", "10.99.0.1/32", "dev", "lo"]);
    ip(&format!("netns add {NETNS}"));
    for step in [
        "link set lo up",
        "link add d0 type dummy",
        "addr add 10.99.0.2/24 dev d0",
        "link set d0 up",
        "route add default via 10.99.0.1",
    ] {
        ip(&format!("-n {NETNS} {step}"));
    }
    ip("addr add 10.99.0.1/32 dev lo");
    File::open(format!("/run/netns/{NETNS}")).unwrap()
}

fn cleanup() {
    let _ = quiet(&["netns", "del", NETNS]);
    let _ = quiet(&["addr", "del", "10.99.0.1/32", "dev", "lo"]);
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn a_containers_connection_to_the_mac_reaches_it_with_its_port_and_its_half_close() {
    let netns = container();
    // The stand-in for a server on the Mac's bridge address: it reads to the end, then answers how much it read.
    let server = TcpListener::bind((MAC, 4242)).unwrap();
    let served = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut got = Vec::new();
        stream.read_to_end(&mut got).unwrap();
        stream
            .write_all(format!("read {} bytes", got.len()).as_bytes())
            .unwrap();
    });
    let opened = inside(netns.as_fd(), || open_sockets(&[], Some(MAC))).unwrap();
    let (listener, mac) = opened.host.unwrap();
    assert_eq!(mac, MAC);
    let accepting = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        // What the rule moved here keeps its destination for the kernel to tell.
        let original = rustix::net::sockopt::ip_original_dst(&stream).unwrap();
        assert_eq!(original, std::net::SocketAddrV4::new(MAC, 4242));
        hostloop::carry(stream, MAC);
    });
    let answer = inside(netns.as_fd(), || {
        let mut stream =
            TcpStream::connect_timeout(&SocketAddr::from((MAC, 4242)), Duration::from_secs(5))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.write_all(&[7u8; 100_000])?;
        stream.shutdown(Shutdown::Write)?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        Ok(answer)
    });
    accepting.join().unwrap();
    served.join().unwrap();
    cleanup();
    assert_eq!(answer.unwrap(), "read 100000 bytes");
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn port_53_of_the_mac_and_other_addresses_are_not_moved() {
    let netns = container();
    let opened = inside(netns.as_fd(), || open_sockets(&[], Some(MAC))).unwrap();
    let (listener, _) = opened.host.unwrap();
    listener.set_nonblocking(true).unwrap();
    // Port 53 of the Mac stays the VM's resolver's (here nothing answers it), and another address is not the Mac.
    let tried = inside(netns.as_fd(), || {
        for to in [
            SocketAddr::from((MAC, 53)),
            SocketAddr::from(([10, 99, 0, 3], 80)),
        ] {
            assert!(
                TcpStream::connect_timeout(&to, Duration::from_millis(300)).is_err(),
                "{to}"
            );
        }
        Ok(())
    });
    let moved = listener.accept();
    cleanup();
    tried.unwrap();
    assert!(moved.is_err(), "a connection was moved to the listener");
}
