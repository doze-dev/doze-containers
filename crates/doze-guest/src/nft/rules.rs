//! From the policy to rule descriptions: the VM's firewall, and the pieces the host's (`rules_host`) shares.

use std::net::{IpAddr, Ipv6Addr};

use doze_runspec::Protocol;
use doze_runspec::net::{Cidr, NetworkPolicy, Policy, Published};

use super::{
    Action, Chain, Elements, Family, Hook, Match, Rule, Ruleset, Set, SetName, TABLE, Uplink,
};

const ICMP: u8 = 1;
pub(super) const TCP: u8 = 6;
pub(super) const UDP: u8 = 17;
const ICMPV6: u8 = 58;

pub(super) fn rule(matches: Vec<Match>, action: Action) -> Rule {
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
pub(super) fn guard_of(network: &NetworkPolicy, rules: &mut Vec<Rule>) {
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

pub(super) fn sets(policy: &Policy, hosts: &[IpAddr]) -> Vec<Set> {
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
pub(super) fn host_addresses(policy: &Policy, uplink: &Uplink) -> Vec<IpAddr> {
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

pub(super) fn isolated_and_routes(policy: &Policy) -> (Vec<String>, Vec<(Cidr, String)>) {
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
