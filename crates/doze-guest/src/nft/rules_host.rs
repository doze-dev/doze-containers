//! From the policy to rule descriptions, for an agent on a real Linux host: its firewall and the kernel's
//! translation of published ports.

use std::net::IpAddr;

use doze_runspec::Protocol;
use doze_runspec::net::{Cidr, Policy, Published};

use super::rules::{TCP, UDP, guard_of, host_addresses, isolated_and_routes, rule, sets};
use super::{Action, Chain, Family, HOST_TABLE, Hook, Match, Rule, Ruleset, SetName, Uplink};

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
/// chain of `host_forward` with policy accept, and masquerade for whatever leaves a network by anything but its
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
