//! The server's sockets in a container's namespace, and the rules that bring its port 53 (and, in the VM, the
//! container's TCP connections to the Mac: `hostloop`) to them.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};

use doze_runspec::net::Cidr;

use crate::nft::{Action, Chain, Family, Hook, Match, Rule, Ruleset};

use super::ADDRESS;

/// What [`open_sockets`] opened: the server's two sockets, and the listener of connections to the Mac when it
/// was asked for one and its rule was made.
pub(in crate::linux::net) struct Opened {
    pub(in crate::linux::net) udp: UdpSocket,
    pub(in crate::linux::net) tcp: TcpListener,
    pub(in crate::linux::net) host: Option<(TcpListener, Ipv4Addr)>,
}

fn dns_rule(to: Ipv4Addr, l4: u8, port: u16) -> Rule {
    Rule {
        matches: vec![
            Match::Family(Family::V4),
            Match::L4(l4),
            Match::Daddr(to.into()),
            Match::Dport(53),
        ],
        action: Action::Dnat(ADDRESS.into(), port),
    }
}

/// The rules that bring the container's TCP connections to `mac` (the router in the VM) and to the doze zone's
/// block on the Mac (`crate::zone`) to `port` on 127.0.0.11, after the DNS rules: port 53 of the router first
/// stays as it was (the VM's resolver, through the NAT).
fn host_rules(mac: Ipv4Addr, port: u16) -> Vec<Rule> {
    let to_mac = || {
        vec![
            Match::Family(Family::V4),
            Match::L4(6),
            Match::Daddr(mac.into()),
        ]
    };
    let mut resolver = to_mac();
    resolver.push(Match::Dport(53));
    let zone = Cidr::new(crate::zone::NET.into(), crate::zone::PREFIX).map(|zone| Rule {
        matches: vec![
            Match::Family(Family::V4),
            Match::L4(6),
            Match::DaddrNet(zone),
        ],
        action: Action::Dnat(ADDRESS.into(), port),
    });
    let mut rules = vec![
        Rule {
            matches: resolver,
            action: Action::Accept,
        },
        Rule {
            matches: to_mac(),
            action: Action::Dnat(ADDRESS.into(), port),
        },
    ];
    rules.extend(zone);
    rules
}

/// Opens the server's two sockets in the calling thread's namespace (a container's). As under Docker they
/// are on ports the kernel picks, and two address-translation rules in the container's own namespace send
/// what the container addresses to 127.0.0.11:53 there; replies come back as from port 53 (the kernel undoes
/// the translation). Port 53 itself stays free, so a container may run a DNS server of its own on every
/// address. If the rules cannot be made, the sockets are on port 53 itself, which answers the same and takes
/// the port, and there is no listener for `mac`.
///
/// With `mac` (in the VM: the router), a third socket listens on 127.0.0.11 for the container's TCP connections
/// to that address and to the doze zone's block, which rules after the DNS rules move there (`hostloop`).
pub(in crate::linux::net) fn open_sockets(
    also: &[Ipv4Addr],
    mac: Option<Ipv4Addr>,
) -> io::Result<Opened> {
    let any = SocketAddr::new(ADDRESS.into(), 0);
    let (udp, tcp) = (UdpSocket::bind(any)?, TcpListener::bind(any)?);
    let (udp_port, tcp_port) = (udp.local_addr()?.port(), tcp.local_addr()?.port());
    let mut rules = Vec::new();
    for to in std::iter::once(ADDRESS).chain(also.iter().copied()) {
        rules.push(dns_rule(to, 17, udp_port));
        rules.push(dns_rule(to, 6, tcp_port));
    }
    let host = match mac {
        Some(mac) => {
            let listener = TcpListener::bind(any)?;
            rules.extend(host_rules(mac, listener.local_addr()?.port()));
            Some((listener, mac))
        }
        None => None,
    };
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
        Ok(()) => Ok(Opened { udp, tcp, host }),
        Err(_) => {
            let at = SocketAddr::new(ADDRESS.into(), 53);
            Ok(Opened {
                udp: UdpSocket::bind(at)?,
                tcp: TcpListener::bind(at)?,
                host: None,
            })
        }
    }
}
