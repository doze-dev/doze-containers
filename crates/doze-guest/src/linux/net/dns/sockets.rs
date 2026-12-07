//! The server's two sockets in a container's namespace, and the rules that bring its port 53 to them.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};

use crate::nft::{Action, Chain, Family, Hook, Match, Rule, Ruleset};

use super::ADDRESS;

/// Opens the server's two sockets in the calling thread's namespace (a container's). As under Docker they
/// are on ports the kernel picks, and two address-translation rules in the container's own namespace send
/// what the container addresses to 127.0.0.11:53 there; replies come back as from port 53 (the kernel undoes
/// the translation). Port 53 itself stays free, so a container may run a DNS server of its own on every
/// address. If the rules cannot be made, the sockets are on port 53 itself, which answers the same and takes
/// the port.
pub(super) fn open_sockets(also: &[Ipv4Addr]) -> io::Result<(UdpSocket, TcpListener)> {
    let any = SocketAddr::new(ADDRESS.into(), 0);
    let (udp, tcp) = (UdpSocket::bind(any)?, TcpListener::bind(any)?);
    let rule = |to: Ipv4Addr, l4: u8, port: u16| Rule {
        matches: vec![
            Match::Family(Family::V4),
            Match::L4(l4),
            Match::Daddr(to.into()),
            Match::Dport(53),
        ],
        action: Action::Dnat(ADDRESS.into(), port),
    };
    let (udp_port, tcp_port) = (udp.local_addr()?.port(), tcp.local_addr()?.port());
    let mut rules = Vec::new();
    for to in std::iter::once(ADDRESS).chain(also.iter().copied()) {
        rules.push(rule(to, 17, udp_port));
        rules.push(rule(to, 6, tcp_port));
    }
    let chain = Chain {
        name: "dns",
        nat: true,
        hook: Hook::Output,
        priority: -100,
        accept: true,
        rules,
    };
    // In the container's own network namespace, so the VM's table name is no other program's.
    let ruleset = Ruleset {
        table: crate::nft::TABLE,
        ipv4_only: false,
        uplink: String::new(),
        sets: Vec::new(),
        chains: vec![chain],
        isolated_bridges: Vec::new(),
        routes: Vec::new(),
    };
    match crate::linux::nftsend::apply(&crate::nft::batch(&ruleset, 1)) {
        Ok(()) => Ok((udp, tcp)),
        Err(_) => {
            let at = SocketAddr::new(ADDRESS.into(), 53);
            Ok((UdpSocket::bind(at)?, TcpListener::bind(at)?))
        }
    }
}
