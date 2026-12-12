//! Walking the rule descriptions the way netfilter walks the rules: the reference the netlink bytes are not.
//!
//! The order is the kernel's for the first packet of a flow: (a frame for a neighbour on the same bridge is
//! switched and sees none of this) the prerouting chains by priority, the routing decision, the input chains or
//! the forward chains, the postrouting chains. A packet the VM itself sends starts at the output chains.

use std::net::IpAddr;

use doze_runspec::Protocol;
use doze_runspec::net::{Transport, Verdict};

use super::{Action, Chain, Elements, Family, Hook, Match, Rule, Ruleset, SetName};

/// How a packet enters the firewall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// The VM itself sends it.
    Local,
    /// It arrives on this interface: a bridge (from a container) or the uplink (from outside).
    Interface(String),
}

/// The first packet of a flow, with what the kernel knows of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    /// Where it enters.
    pub entry: Entry,
    /// Its source address.
    pub source: IpAddr,
    /// Its destination address.
    pub to: IpAddr,
    /// What it carries.
    pub transport: Transport,
}

struct Flow<'a> {
    rules: &'a Ruleset,
    iif: Option<&'a str>,
    oif: Option<&'a str>,
    source: IpAddr,
    to: IpAddr,
    l4: u8,
    port: Option<u16>,
    dnatted: bool,
    masqueraded: bool,
}

fn l4_of(transport: Transport, family: Family) -> (u8, Option<u16>) {
    match transport {
        Transport::Port(Protocol::Tcp, port) => (6, Some(port)),
        Transport::Port(Protocol::Udp, port) => (17, Some(port)),
        Transport::Port(Protocol::Sctp, port) => (132, Some(port)),
        Transport::Icmp if family == Family::V4 => (1, None),
        Transport::Icmp => (58, None),
    }
}

impl<'a> Flow<'a> {
    fn in_set(&self, name: SetName, address: Option<IpAddr>, interface: Option<&str>) -> bool {
        match self.rules.set(name) {
            Some(Elements::Addresses(all)) => address.is_some_and(|a| all.contains(&a)),
            Some(Elements::Interfaces(all)) => {
                interface.is_some_and(|i| all.iter().any(|x| x == i))
            }
            None => false,
        }
    }

    fn matches(&self, condition: &Match) -> bool {
        match condition {
            Match::Iif(name) => self.iif == Some(name.as_str()),
            // `iifname != "x"` on a packet with no input interface compares against an empty name: true.
            Match::IifNot(name) => self.iif != Some(name.as_str()),
            Match::Oif(name) => self.oif == Some(name.as_str()),
            Match::OifNot(name) => self.oif != Some(name.as_str()),
            Match::IifIn(set) => self.in_set(*set, None, self.iif),
            Match::OifIn(set) => self.in_set(*set, None, self.oif),
            Match::Family(family) => Family::of(self.to) == *family,
            Match::L4(number) => self.l4 == *number,
            Match::Saddr(prefix) => prefix.contains(self.source),
            Match::SaddrNot(prefix) => !prefix.contains(self.source),
            Match::Daddr(address) => self.to == *address,
            Match::DaddrIn(set) => self.in_set(*set, Some(self.to), None),
            Match::DaddrNet(prefix) => prefix.contains(self.to),
            Match::DaddrLocal => self.is_local(),
            Match::Dport(port) => self.port == Some(*port),
            // The first packet of a flow is new.
            Match::Established => false,
            Match::Dnatted => self.dnatted,
            // The firewall's packets are containers' and the outside's; none is the agent's own, which is marked.
            Match::Mark(_) => false,
        }
    }

    fn first_match(&self, chain: &'a Chain) -> Option<&'a Rule> {
        chain
            .rules
            .iter()
            .find(|rule| rule.matches.iter().all(|m| self.matches(m)))
    }

    /// Runs every chain of a hook, lowest priority number first. `false`: the packet was dropped.
    fn pass(&mut self, hook: Hook) -> bool {
        let rules = self.rules;
        let mut chains: Vec<&Chain> = rules.chains.iter().filter(|c| c.hook == hook).collect();
        chains.sort_by_key(|c| c.priority);
        for chain in chains {
            match self.first_match(chain).map(|rule| rule.action) {
                Some(Action::Drop) => return false,
                None if !chain.accept => return false,
                Some(Action::Accept | Action::MarkFromConnection) | None => {}
                Some(Action::Dnat(address, port) | Action::DnatKeeping(address, port, _)) => {
                    self.to = address;
                    self.port = Some(port);
                    self.dnatted = true;
                }
                Some(Action::Masquerade) => self.masqueraded = true,
            }
        }
        true
    }

    fn is_local(&self) -> bool {
        let set = if self.to.is_ipv4() {
            SetName::Host4
        } else {
            SetName::Host6
        };
        self.to.is_loopback() || self.in_set(set, Some(self.to), None)
    }

    fn bridge_for(&self, address: IpAddr) -> Option<&'a str> {
        let route = self
            .rules
            .routes
            .iter()
            .find(|(subnet, _)| subnet.contains(address));
        route.map(|(_, bridge)| bridge.as_str())
    }
}

/// What the firewall does with the first packet of a flow.
#[must_use]
pub fn evaluate(rules: &Ruleset, wire: &Wire) -> Verdict {
    let (l4, port) = l4_of(wire.transport, Family::of(wire.to));
    let iif = match &wire.entry {
        Entry::Local => None,
        Entry::Interface(name) => Some(name.as_str()),
    };
    let (source, to) = (wire.source, wire.to);
    let mut flow = Flow {
        rules,
        iif,
        oif: None,
        source,
        to,
        l4,
        port,
        dnatted: false,
        masqueraded: false,
    };
    if let Some(bridge) = iif {
        // A neighbour on the same bridge: switched, not routed. Only port isolation can stop it.
        if !flow.is_local() && flow.bridge_for(wire.to) == Some(bridge) {
            let isolated = rules.isolated_bridges.iter().any(|b| b == bridge);
            return if isolated && wire.source != wire.to {
                Verdict::Drop
            } else {
                Verdict::ToContainer(wire.to, port.unwrap_or(0))
            };
        }
        // A loopback destination on the wire is a martian: routing throws it away.
        if wire.to.is_loopback() || !flow.pass(Hook::Prerouting) {
            return Verdict::Drop;
        }
    } else if !flow.pass(Hook::Output) {
        return Verdict::Drop;
    }
    if flow.is_local() {
        let accepted = iif.is_none() || flow.pass(Hook::Input);
        return if accepted {
            Verdict::ToHost
        } else {
            Verdict::Drop
        };
    }
    flow.oif = Some(flow.bridge_for(flow.to).unwrap_or(rules.uplink.as_str()));
    if (iif.is_some() && !flow.pass(Hook::Forward)) || !flow.pass(Hook::Postrouting) {
        return Verdict::Drop;
    }
    if flow.oif == Some(rules.uplink.as_str()) {
        Verdict::ToOutside {
            masquerade: flow.masqueraded,
        }
    } else {
        Verdict::ToContainer(flow.to, flow.port.unwrap_or(0))
    }
}
