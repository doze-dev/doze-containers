//! Root tests of the road from a container to the Mac (`hostloop`), on a real kernel (`guest-boot/test-linux.sh`
//! runs them with `--include-ignored`, as root, in a privileged container with `ip`).
//!
//! A network namespace stands for a container: a dummy interface with 10.99.0.2/24 and a default route through
//! 10.99.0.1, which stands for the Mac (the router). The test's own namespace stands for the VM's: 10.99.0.1 is an
//! address of its loopback there, and a server on it stands for one on the Mac's bridge address. With no vsock
//! transport there is no helper to ask, so what is checked is the guest's half: the rule in the container's
//! namespace, the listener, the original destination, and the first road, through the VM's NAT, half-close
//! included. The helper's half needs a real Mac: `spikes/e0-containers/engine/host-loopback.sh`.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsFd;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::dns::sockets::{Space, open_sockets};
use super::{hostloop, inside};

pub(super) const MAC: Ipv4Addr = Ipv4Addr::new(10, 99, 0, 1);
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
pub(super) fn container() -> File {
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

pub(super) fn cleanup() {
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
    let opened = inside(netns.as_fd(), || {
        open_sockets(&[], Some(MAC), Space::Container)
    })
    .unwrap();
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
fn port_53_of_the_mac_comes_to_the_dns_server_and_other_addresses_are_not_moved() {
    let netns = container();
    let opened = inside(netns.as_fd(), || {
        open_sockets(&[], Some(MAC), Space::Container)
    })
    .unwrap();
    let (listener, _) = opened.host.unwrap();
    listener.set_nonblocking(true).unwrap();
    // Port 53 of the Mac is the DNS server's (a RUN step's resolver is the router: BuildKit drops 127.0.0.11), and
    // another address is not the Mac.
    let tried = inside(netns.as_fd(), || {
        TcpStream::connect_timeout(&SocketAddr::from((MAC, 53)), Duration::from_secs(5))?;
        let to = SocketAddr::from(([10, 99, 0, 3], 80));
        assert!(TcpStream::connect_timeout(&to, Duration::from_millis(300)).is_err());
        Ok(())
    });
    let asked = opened.tcp.accept();
    let moved = listener.accept();
    cleanup();
    tried.unwrap();
    assert!(
        asked.is_ok(),
        "port 53 of the Mac did not reach the DNS server"
    );
    assert!(
        moved.is_err(),
        "a connection was moved to the host listener"
    );
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn in_the_vms_namespace_the_agents_marked_connection_to_the_mac_is_not_moved() {
    // The stand-in namespace plays the VM's: a `--network host` container's connection is moved, the agent's own
    // (marked, as its NAT road is) is not, so it is never brought back to the agent.
    let netns = container();
    let opened = inside(netns.as_fd(), || open_sockets(&[], Some(MAC), Space::Vm)).unwrap();
    let (listener, _) = opened.host.unwrap();
    let to = SocketAddr::from((MAC, 4242));
    let unmarked = inside(netns.as_fd(), || {
        TcpStream::connect_timeout(&to, Duration::from_secs(5))?;
        Ok(())
    });
    let first = listener.accept();
    listener.set_nonblocking(true).unwrap();
    let marked = inside(netns.as_fd(), || {
        assert!(super::marked::tcp(to, Duration::from_millis(300)).is_err());
        Ok(())
    });
    let second = listener.accept();
    cleanup();
    unmarked.unwrap();
    marked.unwrap();
    assert!(
        first.is_ok(),
        "an unmarked connection to the Mac was not moved"
    );
    assert!(second.is_err(), "the agent's marked connection was moved");
}

#[test]
#[ignore = "needs root and `ip`: guest-boot/test-linux.sh"]
fn a_connection_to_the_doze_zone_is_moved_with_its_address_and_one_outside_it_is_not() {
    let netns = container();
    let opened = inside(netns.as_fd(), || {
        open_sockets(&[], Some(MAC), Space::Container)
    })
    .unwrap();
    let (listener, _) = opened.host.unwrap();
    let zone = std::net::SocketAddrV4::new(Ipv4Addr::new(198, 19, 83, 116), 443);
    let accepting = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let original = rustix::net::sockopt::ip_original_dst(&stream).unwrap();
        listener.set_nonblocking(true).unwrap();
        (original, listener)
    });
    let tried = inside(netns.as_fd(), || {
        // Moved: the listener accepts it (with no helper to ask here, the agent then closes it).
        TcpStream::connect_timeout(&SocketAddr::V4(zone), Duration::from_secs(5))?;
        Ok(())
    });
    let (original, listener) = accepting.join().unwrap();
    // Outside the block (OrbStack's part of 198.19): not moved, so nothing answers it here.
    let outside = inside(netns.as_fd(), || {
        let to = SocketAddr::from(([198, 19, 248, 1], 443));
        assert!(TcpStream::connect_timeout(&to, Duration::from_millis(300)).is_err());
        Ok(())
    });
    let moved = listener.accept();
    cleanup();
    tried.unwrap();
    outside.unwrap();
    assert_eq!(original, zone);
    assert!(moved.is_err(), "a connection outside the block was moved");
}
