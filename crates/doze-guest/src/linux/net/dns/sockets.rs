//! The server's sockets in a container's namespace (or, for `--network host` containers, the VM's own), and the
//! rules that bring its port 53 (and, in the VM, the TCP connections to the Mac: `hostloop`) to them.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};

use doze_runspec::net::Cidr;

use crate::nft::{Action, Chain, Family, Hook, Kept, Match, Rule, Ruleset};

use super::ADDRESS;

/// The mark the agent's own sockets to the Mac carry in the VM's namespace (`SO_MARK`): its connections through the
/// NAT road (`hostloop`) and its questions to the VM's resolvers. The rules made there for `--network host`
/// containers let them pass, or the agent's own connection to the router would be brought back to itself.
pub(crate) const OWN_MARK: u32 = 0x646f_7a65;

/// The table of those rules in the VM's namespace: `crate::nft::TABLE` there is the firewall's.
const VM_TABLE: &str = "doze-host";

/// Where the sockets are opened: which table the rules go in, and whether the agent's own sockets are there too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::linux::net) enum Space {
    /// A container's own namespace: nothing of the agent's is there.
    Container,
    /// The VM's namespace, where `--network host` containers and the agent itself are.
    Vm,
}

/// What [`open_sockets`] opened: the server's two sockets, and the listener of connections to the Mac when it
/// was asked for one and its rule was made.
pub(in crate::linux::net) struct Opened {
    pub(in crate::linux::net) udp: UdpSocket,
    pub(in crate::linux::net) tcp: TcpListener,
    pub(in crate::linux::net) host: Option<(TcpListener, Ipv4Addr)>,
    /// The listener of UDP to the Mac (`hostloop_udp`), in a container's own namespace only.
    pub(in crate::linux::net) host_udp: Option<super::super::hostloop_udp::Road>,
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

/// The rules that bring TCP connections to `mac` (the router in the VM) and to the doze zone's block on the Mac
/// (`crate::zone`) to `port` on 127.0.0.11. They come after the DNS rules, which take port 53 of the router.
fn host_rules(mac: Ipv4Addr, port: u16) -> Vec<Rule> {
    let to = |address: Match| vec![Match::Family(Family::V4), Match::L4(6), address];
    let mut rules = vec![Rule {
        matches: to(Match::Daddr(mac.into())),
        action: Action::Dnat(ADDRESS.into(), port),
    }];
    rules.extend(
        Cidr::new(crate::zone::NET.into(), crate::zone::PREFIX).map(|zone| Rule {
            matches: to(Match::DaddrNet(zone)),
            action: Action::Dnat(ADDRESS.into(), port),
        }),
    );
    rules
}

/// Every rule of the `dns` chain. Port 53 of 127.0.0.11, of each address of `also` (the resolvers a container on
/// the default bridge names) and of the router goes to the server's sockets; with `host_port`, TCP to the router and
/// to the zone goes to the host listener. In the VM's namespace the agent's own marked sockets pass first.
fn rules(
    also: &[Ipv4Addr],
    mac: Option<Ipv4Addr>,
    ports: (u16, u16),
    (host_port, udp_port): (Option<u16>, Option<u16>),
    space: Space,
) -> Vec<Rule> {
    let mut rules = Vec::new();
    if space == Space::Vm {
        rules.push(Rule {
            matches: vec![Match::Mark(OWN_MARK)],
            action: Action::Accept,
        });
    }
    let mut asked = vec![ADDRESS];
    for to in also.iter().chain(mac.as_ref()) {
        if !asked.contains(to) {
            asked.push(*to);
        }
    }
    for to in asked {
        rules.push(dns_rule(to, 17, ports.0));
        rules.push(dns_rule(to, 6, ports.1));
    }
    if let (Some(mac), Some(port)) = (mac, host_port) {
        rules.extend(host_rules(mac, port));
    }
    if let (Some(mac), Some(port), Space::Container) = (mac, udp_port, space) {
        rules.extend(udp_rules(mac, port));
    }
    rules
}

/// The UDP twins of [`host_rules`]: UDP to the router (its port 53 went to the DNS server first) and to the zone's
/// block goes to the UDP listener on 127.0.0.11, and the connection keeps where it was going in its mark.
fn udp_rules(mac: Ipv4Addr, port: u16) -> Vec<Rule> {
    let to = |address: Match| vec![Match::Family(Family::V4), Match::L4(17), address];
    let mut rules = vec![Rule {
        matches: to(Match::Daddr(mac.into())),
        action: Action::DnatKeeping(ADDRESS.into(), port, Kept::Router),
    }];
    rules.extend(
        Cidr::new(crate::zone::NET.into(), crate::zone::PREFIX).map(|zone| Rule {
            matches: to(Match::DaddrNet(zone)),
            action: Action::DnatKeeping(ADDRESS.into(), port, Kept::Zone),
        }),
    );
    rules
}

/// The chain that gives each UDP datagram to 127.0.0.11 its connection's mark: the address translation (and so
/// [`Action::DnatKeeping`]) runs for a connection's first packet only, and the UDP listener reads the mark of each.
fn mark_chain() -> Chain {
    Chain {
        name: "udp-mark",
        nat: false,
        hook: Hook::Output,
        priority: 0,
        accept: true,
        rules: vec![Rule {
            matches: vec![
                Match::Family(Family::V4),
                Match::L4(17),
                Match::Daddr(ADDRESS.into()),
            ],
            action: Action::MarkFromConnection,
        }],
    }
}

/// Opens the server's two sockets in the calling thread's namespace. As under Docker they are on ports the kernel
/// picks, and address-translation rules in that namespace send what is addressed to 127.0.0.11:53 there; replies
/// come back as from port 53 (the kernel undoes the translation). Port 53 itself stays free, so a container may run
/// a DNS server of its own on every address. If the rules cannot be made, the sockets are on port 53 itself, which
/// answers the same and takes the port, and there is no listener for `mac`.
///
/// With `mac` (in the VM: the router), what is sent to the router's port 53 comes here too, and a third socket
/// listens on 127.0.0.11 for TCP connections to the router and to the doze zone's block (`hostloop`). In a
/// container's own namespace a fourth, a UDP socket, takes UDP to them (`hostloop_udp`); without it UDP goes as
/// before.
pub(in crate::linux::net) fn open_sockets(
    also: &[Ipv4Addr],
    mac: Option<Ipv4Addr>,
    space: Space,
) -> io::Result<Opened> {
    let any = SocketAddr::new(ADDRESS.into(), 0);
    let (udp, tcp) = (UdpSocket::bind(any)?, TcpListener::bind(any)?);
    let ports = (udp.local_addr()?.port(), tcp.local_addr()?.port());
    let host = match mac {
        Some(mac) => Some((TcpListener::bind(any)?, mac)),
        None => None,
    };
    let host_port = match &host {
        Some((listener, _)) => Some(listener.local_addr()?.port()),
        None => None,
    };
    let mut host_udp = match (mac, space) {
        (Some(_), Space::Container) => super::super::hostloop_udp::Road::open(),
        _ => None,
    };
    let udp_port = host_udp
        .as_ref()
        .map(super::super::hostloop_udp::Road::port);
    let apply = |udp_port: Option<u16>| {
        let rules = rules(also, mac, ports, (host_port, udp_port), space);
        crate::linux::nftsend::apply(&crate::nft::batch(
            &ruleset(space, rules, udp_port.is_some()),
            1,
        ))
    };
    let mut applied = apply(udp_port);
    // A kernel that refuses the UDP road's rules (no `ct mark`) must not take the TCP road and the names with it.
    if let (Err(e), Some(_)) = (&applied, udp_port) {
        crate::linux::log(&format!(
            "UDP to the Mac is off in this container: {}",
            e.message
        ));
        host_udp = None;
        applied = apply(None);
    }
    match applied {
        Ok(()) => Ok(Opened {
            udp,
            tcp,
            host,
            host_udp,
        }),
        // The VM's namespace is everyone's: its port 53 is not taken.
        Err(e) if space == Space::Vm => Err(io::Error::other(e.message)),
        Err(e) => {
            crate::linux::log(&format!(
                "the names' rules are off in this container: {}",
                e.message
            ));
            let at = SocketAddr::new(ADDRESS.into(), 53);
            Ok(Opened {
                udp: UdpSocket::bind(at)?,
                tcp: TcpListener::bind(at)?,
                host: None,
                host_udp: None,
            })
        }
    }
}

/// The `dns` chain of `rules` in its table, with the chain that marks UDP for the road when `udp`.
fn ruleset(space: Space, rules: Vec<Rule>, udp: bool) -> Ruleset {
    let chain = Chain {
        name: "dns",
        nat: true,
        hook: Hook::Output,
        priority: -100,
        accept: true,
        rules,
    };
    // In a container's own namespace the VM's table name is no other program's; in the VM's it is the firewall's.
    Ruleset {
        table: if space == Space::Vm {
            VM_TABLE
        } else {
            crate::nft::TABLE
        },
        ipv4_only: false,
        uplink: String::new(),
        sets: Vec::new(),
        chains: if udp {
            vec![chain, mark_chain()]
        } else {
            vec![chain]
        },
        isolated_bridges: Vec::new(),
        routes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: Ipv4Addr = Ipv4Addr::new(192, 168, 64, 1);

    fn first_dnat(rules: &[Rule], to: Ipv4Addr, l4: u8, port: u16, marked: bool) -> Option<Action> {
        rules
            .iter()
            .find(|rule| {
                rule.matches.iter().all(|m| match m {
                    Match::Family(f) => *f == Family::V4,
                    Match::L4(n) => *n == l4,
                    Match::Daddr(a) => *a == std::net::IpAddr::from(to),
                    Match::DaddrNet(net) => net.contains(to.into()),
                    Match::Dport(p) => *p == port,
                    Match::Mark(_) => marked,
                    _ => false,
                })
            })
            .map(|rule| rule.action)
    }

    #[test]
    fn the_routers_port_53_comes_to_the_server_and_its_other_ports_to_the_host_listener() {
        let made = rules(
            &[MAC],
            Some(MAC),
            (1001, 1002),
            (Some(1003), None),
            Space::Container,
        );
        let to = std::net::IpAddr::from(ADDRESS);
        assert_eq!(
            first_dnat(&made, MAC, 17, 53, false),
            Some(Action::Dnat(to, 1001))
        );
        assert_eq!(
            first_dnat(&made, MAC, 6, 53, false),
            Some(Action::Dnat(to, 1002))
        );
        assert_eq!(
            first_dnat(&made, MAC, 6, 5432, false),
            Some(Action::Dnat(to, 1003))
        );
        let zone = Ipv4Addr::new(198, 19, 81, 192);
        assert_eq!(
            first_dnat(&made, zone, 6, 80, false),
            Some(Action::Dnat(to, 1003))
        );
        // The router named twice (`also` and `mac`) has its rules once.
        let named = |l4| {
            made.iter()
                .filter(|r| {
                    r.matches.contains(&Match::Daddr(MAC.into()))
                        && r.matches.contains(&Match::L4(l4))
                })
                .count()
        };
        assert_eq!((named(17), named(6)), (1, 2));
        assert!(
            made.iter()
                .all(|r| !r.matches.contains(&Match::Mark(OWN_MARK)))
        );
    }

    #[test]
    fn udp_to_the_router_and_the_zone_goes_to_the_udp_listener_keeping_its_destination() {
        let made = rules(
            &[MAC],
            Some(MAC),
            (1001, 1002),
            (Some(1003), Some(1004)),
            Space::Container,
        );
        let to = std::net::IpAddr::from(ADDRESS);
        // Port 53 of the router stays the DNS server's: its rule comes first.
        assert_eq!(
            first_dnat(&made, MAC, 17, 53, false),
            Some(Action::Dnat(to, 1001))
        );
        assert_eq!(
            first_dnat(&made, MAC, 17, 47_811, false),
            Some(Action::DnatKeeping(to, 1004, Kept::Router))
        );
        let zone = Ipv4Addr::new(198, 19, 81, 192);
        for port in [53, 9000] {
            assert_eq!(
                first_dnat(&made, zone, 17, port, false),
                Some(Action::DnatKeeping(to, 1004, Kept::Zone))
            );
        }
        // Outside the block (OrbStack's part of 198.19) nothing moves it.
        assert_eq!(
            first_dnat(&made, Ipv4Addr::new(198, 19, 248, 1), 17, 9000, false),
            None
        );
        // TCP keeps its own listener.
        assert_eq!(
            first_dnat(&made, MAC, 6, 5432, false),
            Some(Action::Dnat(to, 1003))
        );
        let mark = mark_chain();
        assert_eq!(
            (mark.nat, mark.hook, mark.priority),
            (false, Hook::Output, 0)
        );
        assert_eq!(
            mark.rules.first().map(|r| r.action),
            Some(Action::MarkFromConnection)
        );
    }

    #[test]
    fn in_the_vms_namespace_the_agents_own_sockets_pass_first() {
        let made = rules(
            &[],
            Some(MAC),
            (1001, 1002),
            (Some(1003), Some(1004)),
            Space::Vm,
        );
        assert_eq!(
            made.first(),
            Some(&Rule {
                matches: vec![Match::Mark(OWN_MARK)],
                action: Action::Accept,
            })
        );
        assert_eq!(first_dnat(&made, MAC, 6, 5432, true), Some(Action::Accept));
        // UDP to the Mac is a container's road only: the VM's own UDP to the router (DHCP's renewals) is left alone.
        assert_eq!(first_dnat(&made, MAC, 17, 67, false), None);
        // Without the road (no listener), the router's other ports are left alone.
        let bare = rules(&[], Some(MAC), (1001, 1002), (None, None), Space::Container);
        assert_eq!(first_dnat(&bare, MAC, 6, 5432, false), None);
    }
}
