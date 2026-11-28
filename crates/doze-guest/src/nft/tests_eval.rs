//! The evaluator of the rule descriptions against `doze_runspec::net::allowed`, on every packet of a generated
//! table. They must agree, except where [`super::LEFT`] says why not.

use std::net::IpAddr;

use doze_runspec::Protocol;
use doze_runspec::net::{Origin, Packet, Policy, Transport, Verdict, allowed};

use super::tests_support::{big, ip, policies, uplink};
use super::{Entry, Family, Wire, evaluate, ruleset};

const OUTSIDE: [&str; 3] = ["1.1.1.1", "192.168.64.1", "2606:4700::1111"];

/// Every address worth sending to or from: in each subnet a few hosts, every gateway, the uplink's, loopback,
/// the outside, and what the published ports name.
fn addresses(policy: &Policy) -> Vec<IpAddr> {
    let mut all: Vec<IpAddr> = OUTSIDE.iter().map(|a| ip(a)).collect();
    all.extend([ip("127.0.0.1"), ip("::1"), ip("203.0.113.9")]);
    all.extend(&policy.host_addresses);
    for network in &policy.networks {
        all.extend(&network.gateways);
        for subnet in &network.subnets {
            all.extend([2, 3, 77].iter().filter_map(|n| subnet.nth(*n)));
        }
    }
    for published in &policy.published {
        all.push(published.container_ip);
    }
    all.sort();
    all.dedup();
    all
}

fn transports(policy: &Policy) -> Vec<Transport> {
    let mut all = vec![Transport::Icmp];
    let mut ports: Vec<u16> = policy
        .published
        .iter()
        .flat_map(|p| [p.host_port, p.container_port])
        .collect();
    ports.extend([22, 68]);
    ports.sort_unstable();
    ports.dedup();
    for port in ports {
        all.extend([Protocol::Tcp, Protocol::Udp].map(|p| Transport::Port(p, port)));
    }
    all.push(Transport::Port(Protocol::Sctp, 9003));
    all
}

/// Whether a packet is one of the deliberate differences.
fn left(policy: &Policy, packet: &Packet) -> bool {
    let Transport::Port(protocol, port) = packet.transport else {
        return false;
    };
    policy.published.iter().any(|p| {
        let listens = p.host_ip == packet.to
            || (p.host_ip.is_unspecified() && p.host_ip.is_ipv4() == packet.to.is_ipv4());
        let ours = p.protocol == protocol && p.host_port == port && listens;
        let crosses = Family::of(p.host_ip) != Family::of(p.container_ip);
        ours && (packet.to.is_loopback() || crosses || protocol == Protocol::Sctp)
    })
}

/// The packet as the kernel meets it: which interface it comes in by, and from which address.
fn wire(policy: &Policy, packet: &Packet) -> Option<Wire> {
    let (entry, source) = match packet.from {
        Origin::Host => (
            Entry::Local,
            ip(if packet.to.is_ipv4() {
                "192.168.64.2"
            } else {
                "fd00:64::2"
            }),
        ),
        Origin::Outside => (
            Entry::Interface("eth0".into()),
            ip(if packet.to.is_ipv4() {
                "8.8.8.8"
            } else {
                "2001:db8::8"
            }),
        ),
        Origin::Container(source) => {
            let home = policy
                .networks
                .iter()
                .find(|n| n.subnets.iter().any(|s| s.contains(source)))?;
            (Entry::Interface(home.bridge.clone()), source)
        }
    };
    Some(Wire {
        entry,
        source,
        to: packet.to,
        transport: packet.transport,
    })
}

#[test]
fn the_rules_decide_every_packet_as_the_reference_does() {
    let (mut compared, mut skipped, mut wrong) = (0, 0, Vec::new());
    for policy in policies() {
        let rules = ruleset(&policy, &uplink());
        let everywhere = addresses(&policy);
        let mut origins = vec![Origin::Host, Origin::Outside];
        let inside = |a: &&IpAddr| {
            policy
                .networks
                .iter()
                .any(|n| n.subnets.iter().any(|s| s.contains(**a)))
        };
        origins.extend(
            everywhere
                .iter()
                .filter(inside)
                .map(|a| Origin::Container(*a)),
        );
        for from in origins {
            for to in &everywhere {
                // A container speaks one family at a time, and what it sends to a loopback address never
                // leaves it (the reference calls that "outside", which no firewall is asked about).
                if matches!(from, Origin::Container(s) if s.is_ipv4() != to.is_ipv4() || to.is_loopback())
                {
                    continue;
                }
                for transport in transports(&policy) {
                    let packet = Packet {
                        from,
                        to: *to,
                        transport,
                    };
                    if left(&policy, &packet) {
                        skipped += 1;
                        continue;
                    }
                    let got = evaluate(&rules, &wire(&policy, &packet).unwrap());
                    let want = allowed(&policy, &packet);
                    compared += 1;
                    if got != want {
                        wrong.push(format!(
                            "{packet:?}: the rules say {got:?}, the reference {want:?}"
                        ));
                    }
                }
            }
        }
    }
    println!("{compared} packets compared, {skipped} left out (see LEFT)");
    assert!(
        wrong.is_empty(),
        "{} of {compared} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(compared > 20_000, "{compared}");
}

#[test]
fn a_source_address_from_elsewhere_is_dropped() {
    let policy = big();
    let rules = ruleset(&policy, &uplink());
    let tcp = Transport::Port(Protocol::Tcp, 80);
    let from = |interface: &str, source: &str, to: &str| {
        let entry = Entry::Interface(interface.to_owned());
        evaluate(
            &rules,
            &Wire {
                entry,
                source: ip(source),
                to: ip(to),
                transport: tcp,
            },
        )
    };
    // A container of network a claiming an address of network b, to reach b's containers or the outside.
    assert_eq!(from("br-a", "172.19.0.9", "172.19.0.2"), Verdict::Drop);
    assert_eq!(from("br-a", "172.19.0.9", "1.1.1.1"), Verdict::Drop);
    assert_eq!(from("br-a", "8.8.8.8", "172.18.0.1"), Verdict::Drop);
    // The outside claiming a container's address.
    assert_eq!(from("eth0", "172.18.0.2", "192.168.64.2"), Verdict::Drop);
    // IPv6 on a network that has none, but for link-local (neighbour discovery to the bridge).
    assert_eq!(from("br-a", "fd00:1::2", "2606:4700::1111"), Verdict::Drop);
    assert_eq!(
        from("br-b", "fd00:19::2", "2606:4700::1111"),
        Verdict::ToOutside { masquerade: true }
    );
    // LEFT: on its own bridge the frame is switched before any rule.
    assert_eq!(
        from("br-a", "8.8.8.8", "172.18.0.2"),
        Verdict::ToContainer(ip("172.18.0.2"), 80)
    );
}

#[test]
fn a_published_port_is_reached_from_its_own_network_with_the_source_rewritten() {
    let policy = big();
    let rules = ruleset(&policy, &uplink());
    let entry = Entry::Interface("br-a".to_owned());
    let transport = Transport::Port(Protocol::Tcp, 8080);
    let own = Wire {
        entry,
        source: ip("172.18.0.2"),
        to: ip("172.18.0.1"),
        transport,
    };
    assert_eq!(
        evaluate(&rules, &own),
        Verdict::ToContainer(ip("172.18.0.2"), 80)
    );
    let snat = rules.chains.iter().find(|c| c.name == "masq_out").unwrap();
    let hairpin = snat
        .rules
        .iter()
        .filter(|r| r.matches.contains(&super::Match::Dnatted));
    assert_eq!(
        hairpin.count(),
        6,
        "one per subnet of a network that is not internal"
    );
    assert_eq!(rules.isolated_bridges, ["br-noicc"]);
}
