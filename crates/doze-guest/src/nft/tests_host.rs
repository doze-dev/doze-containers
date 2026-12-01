//! The host shape (`ruleset_host`): what an agent on a real Linux host puts in the kernel, which must judge only
//! the agent's own bridges and leave everything else the host does as it was.

use doze_runspec::Protocol;
use doze_runspec::net::{Transport, Verdict};

use super::tests_support::{big, ip, policies, uplink};
use super::{
    Action, Entry, HOST_TABLE, Hook, Match, Wire, batch, messages, remove_table_batch, ruleset_host,
};

fn from(entry: &str, source: &str, to: &str, port: u16) -> Wire {
    Wire {
        entry: Entry::Interface(entry.to_owned()),
        source: ip(source),
        to: ip(to),
        transport: Transport::Port(Protocol::Tcp, port),
    }
}

#[test]
fn on_a_host_only_the_agents_bridges_are_judged() {
    let rules = ruleset_host(&big(), &uplink());
    let verdict = |wire: &Wire| super::evaluate(&rules, wire);
    // A container reaches the outside, masqueraded, whichever interface leads there.
    assert_eq!(
        verdict(&from("br-a", "172.18.0.2", "1.1.1.1", 443)),
        Verdict::ToOutside { masquerade: true }
    );
    // A network without masquerade still goes out, as itself.
    assert_eq!(
        verdict(&from("br-nomasq", "10.77.0.2", "1.1.1.1", 443)),
        Verdict::ToOutside { masquerade: false }
    );
    // An internal network goes nowhere but its bridge.
    assert_eq!(
        verdict(&from("br-int", "172.20.0.2", "1.1.1.1", 443)),
        Verdict::Drop
    );
    // One network to another: Docker's isolation.
    assert_eq!(
        verdict(&from("br-a", "172.18.0.2", "172.19.0.2", 80)),
        Verdict::Drop
    );
    // Nothing from outside reaches a container directly (published ports come through the engine's listener).
    assert_eq!(
        verdict(&from("eth0", "192.168.64.1", "172.18.0.2", 80)),
        Verdict::Drop
    );
    // The host's own services are the host's business: SSH from outside, and a container calling the host.
    assert_eq!(
        verdict(&from("eth0", "192.168.64.1", "192.168.64.2", 22)),
        Verdict::ToHost
    );
    assert_eq!(
        verdict(&from("br-a", "172.18.0.2", "172.18.0.1", 22)),
        Verdict::ToHost
    );
    // ...but not from an internal network.
    assert_eq!(
        verdict(&from("br-int", "172.20.0.2", "192.168.64.2", 22)),
        Verdict::Drop
    );
    // A container claiming another network's address is dropped where it enters.
    assert_eq!(
        verdict(&from("br-a", "172.19.0.9", "1.1.1.1", 443)),
        Verdict::Drop
    );
}

#[test]
fn on_a_host_nothing_names_the_uplink_and_nothing_is_translated_or_dropped_by_default() {
    for policy in policies() {
        let rules = ruleset_host(&policy, &uplink());
        assert_eq!(rules.table, HOST_TABLE);
        let names: Vec<&str> = rules.chains.iter().map(|c| c.name).collect();
        assert_eq!(names, ["guard", "input", "forward", "masq_out"]);
        for chain in &rules.chains {
            assert!(
                chain.accept,
                "{}: a host's packets pass by default",
                chain.name
            );
            assert_ne!(
                chain.hook,
                Hook::Output,
                "no translation of what the host sends"
            );
            for rule in &chain.rules {
                assert!(
                    !matches!(rule.action, Action::Dnat(..)),
                    "no published port is translated on a host"
                );
                for condition in &rule.matches {
                    let named = match condition {
                        Match::Iif(n) | Match::IifNot(n) | Match::Oif(n) | Match::OifNot(n) => {
                            Some(n.as_str())
                        }
                        _ => None,
                    };
                    assert_ne!(
                        named,
                        Some("eth0"),
                        "{}: the uplink is never named",
                        chain.name
                    );
                }
            }
        }
    }
}

/// With br_netfilter loaded, frames switched inside one bridge reach the forward hook with that bridge in and
/// out: they must pass, internal networks included.
#[test]
fn on_a_host_traffic_within_one_bridge_passes_the_forward_chain() {
    let rules = ruleset_host(&big(), &uplink());
    let forward = rules.chains.iter().find(|c| c.name == "forward").unwrap();
    for bridge in ["br-a", "br-int", "br-noicc"] {
        let first = forward.rules.iter().position(|r| {
            r.matches.contains(&Match::Iif(bridge.into()))
                && r.matches.contains(&Match::Oif(bridge.into()))
        });
        let drop = forward
            .rules
            .iter()
            .position(|r| r.action == Action::Drop)
            .unwrap();
        let first = first.unwrap_or_else(|| panic!("{bridge}: no rule for its own traffic"));
        assert!(
            first < drop,
            "{bridge}: its own traffic is accepted before any drop"
        );
        assert_eq!(forward.rules[first].action, Action::Accept);
    }
}

#[test]
fn on_a_host_every_message_names_the_hosts_table_and_removal_deletes_only_it() {
    let bytes = batch(&ruleset_host(&big(), &uplink()), 1);
    let listed = messages(&bytes);
    assert!(listed.len() > 10);
    for (_, what, name) in &listed[1..listed.len() - 1] {
        if *what == "add table" {
            assert_eq!(name, HOST_TABLE);
        }
        assert_ne!(
            name, "doze",
            "{what}: the VM's table is never touched on a host"
        );
    }
    assert_eq!(
        messages(&remove_table_batch(HOST_TABLE, 7))[1],
        (8, "delete table", HOST_TABLE.to_owned())
    );
}

/// Published ports on a host: one translation per IPv4 port, for any of the host's addresses (`fib daddr type
/// local`) or the one it is published on, in both the arriving and the host's own chain; nothing for IPv6, a
/// port crossing families, or SCTP (the engine's relay carries those); the answers' way back rewritten for a
/// connection from the host's loopback and one from the container's own network. In a table of the `ip` family.
#[test]
#[allow(clippy::too_many_lines)] // WHY: one table read rule by rule, top to bottom
fn on_a_host_published_ports_are_the_kernels_translation_in_an_ipv4_table_of_their_own() {
    use super::{PORTS_TABLE, ports_host};
    let policy = big();
    let rules = ports_host(&policy);
    assert_eq!((rules.table, rules.ipv4_only), (PORTS_TABLE, true));
    let dnat_in = &rules
        .chains
        .iter()
        .find(|c| c.name == "dnat_in")
        .unwrap()
        .rules;
    let dnat_out = &rules
        .chains
        .iter()
        .find(|c| c.name == "dnat_out")
        .unwrap()
        .rules;
    assert_eq!(
        dnat_in, dnat_out,
        "the host's own connections are translated as arriving ones are"
    );
    let ported: Vec<(u16, bool)> = dnat_in
        .iter()
        .map(|r| {
            let port = r.matches.iter().find_map(|m| match m {
                Match::Dport(p) => Some(*p),
                _ => None,
            });
            (port.unwrap(), r.matches.contains(&Match::DaddrLocal))
        })
        .collect();
    // 8080/tcp and 5353/udp on 0.0.0.0, 9000 on the uplink's address, 9001 on a gateway, 9002 on 127.0.0.1,
    // 9004 on an address the host does not have (it is translated if one arrives: the kernel says whose it is).
    assert_eq!(
        ported,
        [
            (8080, true),
            (5353, true),
            (9000, false),
            (9001, false),
            (9002, false),
            (9004, false)
        ]
    );
    assert!(
        dnat_in
            .iter()
            .all(|r| matches!(r.action, Action::Dnat(a, _) if a.is_ipv4()))
    );
    let masq = &rules
        .chains
        .iter()
        .find(|c| c.name == "masq_out")
        .unwrap()
        .rules;
    assert!(masq.iter().any(|r| {
        r.matches
            .contains(&Match::Saddr(super::tests_support::cidr("127.0.0.0/8")))
    }));
    assert!(masq.iter().any(|r| r.matches.contains(&Match::Dnatted)));
    let bytes = batch(&rules, 1);
    let listed = messages(&bytes);
    assert!(
        listed
            .iter()
            .any(|(_, what, name)| *what == "add table" && name == PORTS_TABLE)
    );
    // Every nf_tables message of the batch is of the ip family (NFPROTO_IPV4, the first byte after the header).
    let mut rest = &bytes[..];
    while rest.len() >= 20 {
        let length = u32::from_ne_bytes(rest[0..4].try_into().unwrap()) as usize;
        let kind = u16::from_ne_bytes(rest[4..6].try_into().unwrap());
        if kind >> 8 == 10 {
            assert_eq!(rest[16], 2, "NFPROTO_IPV4");
        }
        rest = &rest[(length + 3) & !3..];
    }
}

/// The bridges route 127/8 on a host (for the host's own connections to published ports): the guard drops
/// whatever a container addresses there, before routing.
#[test]
fn on_a_host_a_container_cannot_reach_the_hosts_loopback_through_its_bridge() {
    let rules = ruleset_host(&big(), &uplink());
    let guard = &rules
        .chains
        .iter()
        .find(|c| c.name == "guard")
        .unwrap()
        .rules;
    for bridge in ["br-a", "br-int", "br-nomasq"] {
        assert!(guard.iter().any(|r| {
            r.action == Action::Drop
                && r.matches.contains(&Match::Iif(bridge.into()))
                && r.matches
                    .contains(&Match::DaddrNet(super::tests_support::cidr("127.0.0.0/8")))
        }));
    }
    assert_eq!(
        super::evaluate(&rules, &from("br-a", "172.18.0.2", "127.0.0.1", 631)),
        Verdict::Drop
    );
}
