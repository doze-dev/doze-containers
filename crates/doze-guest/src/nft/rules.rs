//! From the policy to rule descriptions.

use std::net::{IpAddr, Ipv6Addr};

use doze_runspec::Protocol;
use doze_runspec::net::{Cidr, NetworkPolicy, Policy, Published};

use super::{
    Action, Chain, Elements, Family, HOST_TABLE, Hook, Match, Rule, Ruleset, Set, SetName, TABLE,
    Uplink,
};

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMPV6: u8 = 58;

fn rule(matches: Vec<Match>, action: Action) -> Rule {
    Rule { matches, action }
}

fn link_local() -> Option<Cidr> {
    Cidr::new(IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)), 10)
}

fn subnet_of(network: &NetworkPolicy, family: Family) -> Option<Cidr> {
    let found = network
        .subnets
        .iter()
        .find(|s| Family::of(s.address()) == family);
    found.map(Cidr::network)
}

/// The rules that keep addresses where they belong, for one network.
fn guard_of(network: &NetworkPolicy, rules: &mut Vec<Rule>) {
    let bridge = || Match::Iif(network.bridge.clone());
    for family in [Family::V4, Family::V6] {
        let mut wrong = vec![bridge(), Match::Family(family)];
        if let Some(subnet) = subnet_of(network, family) {
            wrong.push(Match::SaddrNot(subnet));
            let claimed = vec![
                Match::IifNot(network.bridge.clone()),
                Match::Family(family),
                Match::Saddr(subnet),
            ];
            rules.push(rule(claimed, Action::Drop));
        }
        // Neighbour discovery speaks from link-local addresses whether or not the network has IPv6.
        if let (Family::V6, Some(local)) = (family, link_local()) {
            wrong.push(Match::SaddrNot(local));
        }
        rules.push(rule(wrong, Action::Drop));
    }
}

/// The destination rewrite of one published port, or nothing where [`super::LEFT`] says so.
fn dnat_of(published: &Published, hosts: &[IpAddr]) -> Option<Rule> {
    let l4 = match published.protocol {
        Protocol::Tcp => TCP,
        Protocol::Udp => UDP,
        Protocol::Sctp => return None,
    };
    let family = Family::of(published.host_ip);
    if published.host_ip.is_loopback() || Family::of(published.container_ip) != family {
        return None;
    }
    let at = if published.host_ip.is_unspecified() {
        Match::DaddrIn(if family == Family::V4 {
            SetName::Host4
        } else {
            SetName::Host6
        })
    } else if hosts.contains(&published.host_ip) {
        Match::Daddr(published.host_ip)
    } else {
        // An address the VM does not have: nothing arrives for it.
        return None;
    };
    let matches = vec![
        Match::Family(family),
        Match::L4(l4),
        at,
        Match::Dport(published.host_port),
    ];
    Some(rule(
        matches,
        Action::Dnat(published.container_ip, published.container_port),
    ))
}

fn nat_chains(policy: &Policy, uplink: &str, hosts: &[IpAddr]) -> [Chain; 3] {
    let dnat: Vec<Rule> = policy
        .published
        .iter()
        .filter_map(|p| dnat_of(p, hosts))
        .collect();
    let mut arriving = Vec::new();
    for (family, set) in [(Family::V4, SetName::Gw4), (Family::V6, SetName::Gw6)] {
        let matches = vec![
            Match::Iif(uplink.to_owned()),
            Match::Family(family),
            Match::DaddrIn(set),
        ];
        arriving.push(rule(matches, Action::Accept));
    }
    arriving.extend(dnat.iter().cloned());
    let mut leaving = Vec::new();
    for network in policy.networks.iter().filter(|n| !n.internal) {
        for subnet in network.subnets.iter().map(Cidr::network) {
            let family = Match::Family(Family::of(subnet.address()));
            if network.masquerade {
                let out = vec![
                    Match::Oif(uplink.to_owned()),
                    family.clone(),
                    Match::Saddr(subnet),
                ];
                leaving.push(rule(out, Action::Masquerade));
            }
            // A published port reached from the network of the container behind it: the reply must come back
            // through the VM, or the client sees an answer from an address it never spoke to.
            let back = vec![
                Match::Oif(network.bridge.clone()),
                family,
                Match::Saddr(subnet),
                Match::Dnatted,
            ];
            leaving.push(rule(back, Action::Masquerade));
        }
    }
    let chain = |name, hook, priority, rules| Chain {
        name,
        nat: true,
        hook,
        priority,
        accept: true,
        rules,
    };
    [
        chain("dnat_in", Hook::Prerouting, -100, arriving),
        chain("dnat_out", Hook::Output, -100, dnat),
        chain("masq_out", Hook::Postrouting, 100, leaving),
    ]
}

fn filter_chains(policy: &Policy, uplink: &str) -> [Chain; 3] {
    // What the VM sends to one of its own addresses comes back in on loopback, with a bridge's address as its
    // source: that is not a claim on a network's addresses from elsewhere.
    let mut guard = vec![rule(vec![Match::Iif("lo".to_owned())], Action::Accept)];
    for network in &policy.networks {
        guard_of(network, &mut guard);
    }
    let from_uplink = || Match::Iif(uplink.to_owned());
    let mut input = vec![
        rule(vec![Match::Established], Action::Accept),
        rule(vec![Match::IifIn(SetName::Internal)], Action::Drop),
    ];
    for (family, set) in [(Family::V4, SetName::Gw4), (Family::V6, SetName::Gw6)] {
        let matches = vec![from_uplink(), Match::Family(family), Match::DaddrIn(set)];
        input.push(rule(matches, Action::Drop));
    }
    input.push(rule(vec![from_uplink(), Match::L4(ICMP)], Action::Accept));
    input.push(rule(vec![from_uplink(), Match::L4(ICMPV6)], Action::Accept));
    // The agent's own DHCP client: before the VM has an address, the server's OFFER and ACK come as
    // broadcasts to port 68, which no connection-tracking entry matches. (A renewal is unicast and its reply
    // is "established".)
    let dhcp = vec![
        from_uplink(),
        Match::Family(Family::V4),
        Match::L4(UDP),
        Match::Daddr(IpAddr::V4(std::net::Ipv4Addr::BROADCAST)),
        Match::Dport(68),
    ];
    input.push(rule(dhcp, Action::Accept));
    input.push(rule(vec![from_uplink()], Action::Drop));
    let forward = vec![
        rule(vec![Match::Established], Action::Accept),
        rule(vec![Match::IifIn(SetName::Internal)], Action::Drop),
        rule(vec![Match::OifIn(SetName::Internal)], Action::Drop),
        rule(vec![Match::Dnatted], Action::Accept),
        rule(
            vec![
                Match::IifIn(SetName::Bridges),
                Match::Oif(uplink.to_owned()),
            ],
            Action::Accept,
        ),
    ];
    let chain = |name, hook, priority, accept, rules| Chain {
        name,
        nat: false,
        hook,
        priority,
        accept,
        rules,
    };
    [
        chain("guard", Hook::Prerouting, -300, true, guard),
        chain("input", Hook::Input, 0, true, input),
        chain("forward", Hook::Forward, 0, false, forward),
    ]
}

fn sets(policy: &Policy, hosts: &[IpAddr]) -> Vec<Set> {
    let gateways = || {
        policy
            .networks
            .iter()
            .flat_map(|n| n.gateways.iter().copied())
    };
    let of = |family: Family, all: &mut dyn Iterator<Item = IpAddr>| {
        Elements::Addresses(all.filter(|a| Family::of(*a) == family).collect())
    };
    let bridges = |internal_only: bool| {
        let chosen = policy
            .networks
            .iter()
            .filter(|n| n.internal || !internal_only);
        Elements::Interfaces(chosen.map(|n| n.bridge.clone()).collect())
    };
    vec![
        Set {
            name: SetName::Gw4,
            elements: of(Family::V4, &mut gateways()),
        },
        Set {
            name: SetName::Gw6,
            elements: of(Family::V6, &mut gateways()),
        },
        Set {
            name: SetName::Host4,
            elements: of(Family::V4, &mut hosts.iter().copied()),
        },
        Set {
            name: SetName::Host6,
            elements: of(Family::V6, &mut hosts.iter().copied()),
        },
        Set {
            name: SetName::Bridges,
            elements: bridges(false),
        },
        Set {
            name: SetName::Internal,
            elements: bridges(true),
        },
    ]
}

/// Every address of the machine the policy names: the policy's own, the uplink's and the gateways', once each.
fn host_addresses(policy: &Policy, uplink: &Uplink) -> Vec<IpAddr> {
    let mut hosts: Vec<IpAddr> = Vec::new();
    let gateways = policy.networks.iter().flat_map(|n| n.gateways.iter());
    for address in policy
        .host_addresses
        .iter()
        .chain(&uplink.addresses)
        .chain(gateways)
    {
        if !hosts.contains(address) {
            hosts.push(*address);
        }
    }
    hosts
}

fn isolated_and_routes(policy: &Policy) -> (Vec<String>, Vec<(Cidr, String)>) {
    let isolated = policy.networks.iter().filter(|n| !n.inter_container);
    let routes = policy
        .networks
        .iter()
        .flat_map(|n| n.subnets.iter().map(|s| (s.network(), n.bridge.clone())));
    (
        isolated.map(|n| n.bridge.clone()).collect(),
        routes.collect(),
    )
}

/// The firewall for a policy: six chains and six sets of one fixed shape (the module's documentation shows it),
/// which bridges need their ports isolated, and the routes the evaluator needs.
#[must_use]
pub fn ruleset(policy: &Policy, uplink: &Uplink) -> Ruleset {
    let hosts = host_addresses(policy, uplink);
    let [guard, input, forward] = filter_chains(policy, &uplink.interface);
    let [dnat_in, dnat_out, snat] = nat_chains(policy, &uplink.interface, &hosts);
    let (isolated_bridges, routes) = isolated_and_routes(policy);
    Ruleset {
        table: TABLE,
        ipv4_only: false,
        uplink: uplink.interface.clone(),
        sets: sets(policy, &hosts),
        chains: vec![guard, dnat_in, dnat_out, input, forward, snat],
        isolated_bridges,
        routes,
    }
}

/// The host shape's forward chain: only what enters or crosses the agent's bridges is judged; anything else the
/// host forwards passes this chain as it would without it (policy accept).
fn host_forward(policy: &Policy) -> Vec<Rule> {
    let mut forward = vec![rule(vec![Match::Established], Action::Accept)];
    // Within one bridge (seen here only when br_netfilter sends switched frames through the IP hooks): the bridge's
    // own business, as without br_netfilter. nf_tables cannot compare iifname with oifname, so one rule each.
    for network in &policy.networks {
        let same = vec![
            Match::Iif(network.bridge.clone()),
            Match::Oif(network.bridge.clone()),
        ];
        forward.push(rule(same, Action::Accept));
    }
    forward.extend([
        rule(vec![Match::IifIn(SetName::Internal)], Action::Drop),
        rule(vec![Match::OifIn(SetName::Internal)], Action::Drop),
        // A published port the kernel translated (`ports_host`): from outside, from the host, from another
        // network's container.
        rule(vec![Match::Dnatted], Action::Accept),
        // From one of the agent's networks to another: Docker's isolation between bridge networks.
        rule(
            vec![
                Match::IifIn(SetName::Bridges),
                Match::OifIn(SetName::Bridges),
            ],
            Action::Drop,
        ),
        // Out to anything else: the host's uplinks, a VPN, another program's network.
        rule(vec![Match::IifIn(SetName::Bridges)], Action::Accept),
        // Nothing new from elsewhere into a container: published ports come in through the engine's listeners.
        rule(vec![Match::OifIn(SetName::Bridges)], Action::Drop),
    ]);
    forward
}

/// The firewall of an agent on a real Linux host (the module's documentation, "On a Linux host"): table
/// [`HOST_TABLE`], the same guard, an input chain that drops only what an internal network sends, the forward
/// chain of [`host_forward`] with policy accept, and masquerade for whatever leaves a network by anything but its
/// own bridge. No published port is translated.
#[must_use]
pub fn ruleset_host(policy: &Policy, uplink: &Uplink) -> Ruleset {
    let hosts = host_addresses(policy, uplink);
    let mut guard = vec![rule(vec![Match::Iif("lo".to_owned())], Action::Accept)];
    // The bridges route loopback addresses (`route_localnet`, so that the host's own 127.0.0.1 reaches a
    // published port by the kernel's translation): nothing a container sends may be addressed to them, or it
    // would reach the host's services that listen on 127.0.0.1 only (what CVE-2020-8558 was for kube-proxy).
    for network in &policy.networks {
        let loopback = Cidr::new(IpAddr::from([127, 0, 0, 0]), 8);
        if let Some(loopback) = loopback {
            let to_loopback = vec![
                Match::Iif(network.bridge.clone()),
                Match::Family(Family::V4),
                Match::DaddrNet(loopback),
            ];
            guard.push(rule(to_loopback, Action::Drop));
        }
    }
    for network in &policy.networks {
        guard_of(network, &mut guard);
    }
    let input = vec![
        rule(vec![Match::Established], Action::Accept),
        rule(vec![Match::IifIn(SetName::Internal)], Action::Drop),
    ];
    let mut leaving = Vec::new();
    for network in policy
        .networks
        .iter()
        .filter(|n| !n.internal && n.masquerade)
    {
        for subnet in network.subnets.iter().map(Cidr::network) {
            let out = vec![
                Match::OifNot(network.bridge.clone()),
                Match::Family(Family::of(subnet.address())),
                Match::Saddr(subnet),
            ];
            leaving.push(rule(out, Action::Masquerade));
        }
    }
    let chain = |name, nat, hook, priority, rules| Chain {
        name,
        nat,
        hook,
        priority,
        accept: true,
        rules,
    };
    let (isolated_bridges, routes) = isolated_and_routes(policy);
    Ruleset {
        table: HOST_TABLE,
        ipv4_only: false,
        uplink: uplink.interface.clone(),
        sets: sets(policy, &hosts),
        chains: vec![
            chain("guard", false, Hook::Prerouting, -300, guard),
            chain("input", false, Hook::Input, 0, input),
            chain("forward", false, Hook::Forward, 0, host_forward(policy)),
            chain("masq_out", true, Hook::Postrouting, 100, leaving),
        ],
        isolated_bridges,
        routes,
    }
}

/// A published port as the kernel's translation on a Linux host: the destination is one of the host's own
/// addresses (`fib daddr type local`, whatever the host's addresses are now) or the one address the port is
/// published on, and the port. IPv4 only; a port on an IPv6 address, or crossing families, is the engine's relay.
fn host_dnat(published: &Published) -> Option<Rule> {
    let l4 = match published.protocol {
        Protocol::Tcp => TCP,
        Protocol::Udp => UDP,
        Protocol::Sctp => return None,
    };
    let (IpAddr::V4(host), IpAddr::V4(_)) = (published.host_ip, published.container_ip) else {
        return None;
    };
    let at = if host.is_unspecified() {
        Match::DaddrLocal
    } else {
        Match::Daddr(published.host_ip)
    };
    Some(rule(
        vec![at, Match::L4(l4), Match::Dport(published.host_port)],
        Action::Dnat(published.container_ip, published.container_port),
    ))
}

/// The published ports of an agent on a Linux host, translated by the kernel ([`super::PORTS_TABLE`], family
/// `ip`): what arrives for the host's address and port (`prerouting`) and what the host itself sends there,
/// 127.0.0.1 included (`output`), goes to the container's address. Two rewrites of the source make the
/// answers come back the same way: a connection from the host's loopback (the bridges route 127/8, and the
/// container cannot answer 127.0.0.1) and one from the publishing container's own network (it would answer its
/// neighbour directly). The engine still listens on each port: what this table does not translate (a port on
/// IPv6, a container that sleeps, a kernel without these expressions) reaches the engine's relay.
#[must_use]
pub fn ports_host(policy: &Policy) -> Ruleset {
    let dnat: Vec<Rule> = policy.published.iter().filter_map(host_dnat).collect();
    let mut leaving = Vec::new();
    let loopback = Cidr::new(IpAddr::from([127, 0, 0, 0]), 8);
    for network in policy.networks.iter().filter(|n| !n.internal) {
        if let Some(loopback) = loopback {
            let from_loopback = vec![Match::Oif(network.bridge.clone()), Match::Saddr(loopback)];
            leaving.push(rule(from_loopback, Action::Masquerade));
        }
        for subnet in network
            .subnets
            .iter()
            .filter(|s| s.is_ipv4())
            .map(Cidr::network)
        {
            let back = vec![
                Match::Oif(network.bridge.clone()),
                Match::Saddr(subnet),
                Match::Dnatted,
            ];
            leaving.push(rule(back, Action::Masquerade));
        }
    }
    let chain = |name, hook, priority, rules| Chain {
        name,
        nat: true,
        hook,
        priority,
        accept: true,
        rules,
    };
    let (isolated_bridges, routes) = isolated_and_routes(policy);
    Ruleset {
        table: super::PORTS_TABLE,
        ipv4_only: true,
        uplink: String::new(),
        sets: Vec::new(),
        chains: vec![
            chain("dnat_in", Hook::Prerouting, -100, dnat.clone()),
            chain("dnat_out", Hook::Output, -100, dnat),
            chain("masq_out", Hook::Postrouting, 100, leaving),
        ],
        isolated_bridges,
        routes,
    }
}
