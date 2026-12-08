//! Policies for the tests: several kinds of network and of published port.

use std::net::IpAddr;

use doze_runspec::Protocol;
use doze_runspec::net::{Cidr, NetworkPolicy, Policy, Published};

use super::Uplink;

pub(crate) fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

pub(crate) fn cidr(text: &str) -> Cidr {
    let (address, prefix) = text.split_once('/').unwrap();
    Cidr::new(ip(address), prefix.parse().unwrap()).unwrap()
}

pub(crate) fn network(name: &str, subnets: &[&str], gateways: &[&str]) -> NetworkPolicy {
    NetworkPolicy {
        name: name.to_owned(),
        bridge: format!("br-{name}"),
        subnets: subnets.iter().map(|s| cidr(s)).collect(),
        gateways: gateways.iter().map(|g| ip(g)).collect(),
        internal: false,
        inter_container: true,
        masquerade: true,
    }
}

pub(crate) fn published(
    host: &str,
    port: u16,
    protocol: Protocol,
    to: &str,
    to_port: u16,
) -> Published {
    Published {
        container: "c".to_owned(),
        host_ip: ip(host),
        host_port: port,
        protocol,
        container_ip: ip(to),
        container_port: to_port,
    }
}

pub(crate) fn uplink() -> Uplink {
    Uplink {
        interface: "eth0".to_owned(),
        addresses: vec![ip("192.168.64.2"), ip("fd00:64::2")],
    }
}

/// Five networks of every kind, IPv4 and IPv6, and ports published in every way the rules know.
pub(crate) fn big() -> Policy {
    let mut internal = network("int", &["172.20.0.0/16", "fd00:20::/64"], &[]);
    internal.internal = true;
    let mut quiet = network("noicc", &["172.21.0.0/16"], &["172.21.0.1"]);
    quiet.inter_container = false;
    let mut plain = network(
        "nomasq",
        &["10.77.0.0/24", "fd00:77::/64"],
        &["10.77.0.1", "fd00:77::1"],
    );
    plain.masquerade = false;
    Policy {
        networks: vec![
            network("a", &["172.18.0.0/16"], &["172.18.0.1"]),
            network(
                "b",
                &["172.19.0.0/16", "fd00:19::/64"],
                &["172.19.0.1", "fd00:19::1"],
            ),
            internal,
            quiet,
            plain,
        ],
        published: vec![
            published("0.0.0.0", 8080, Protocol::Tcp, "172.18.0.2", 80),
            published("::", 8080, Protocol::Tcp, "172.18.0.2", 80),
            published("0.0.0.0", 5353, Protocol::Udp, "172.19.0.2", 53),
            published("::", 5353, Protocol::Udp, "fd00:19::2", 53),
            published("192.168.64.2", 9000, Protocol::Tcp, "172.21.0.2", 9000),
            published("172.19.0.1", 9001, Protocol::Tcp, "10.77.0.2", 1),
            published("127.0.0.1", 9002, Protocol::Tcp, "172.18.0.3", 2),
            published("0.0.0.0", 9003, Protocol::Sctp, "172.18.0.3", 3),
            published("203.0.113.9", 9004, Protocol::Tcp, "172.18.0.3", 4),
        ],
        host_addresses: uplink().addresses,
        named: Vec::new(),
    }
}

/// Smaller shapes: nothing at all, one network, two with a port.
pub(crate) fn policies() -> Vec<Policy> {
    let hosts = uplink().addresses;
    let one = Policy {
        networks: vec![network("a", &["172.18.0.0/16"], &["172.18.0.1"])],
        published: Vec::new(),
        host_addresses: hosts.clone(),
        named: Vec::new(),
    };
    let two = Policy {
        networks: vec![
            network("a", &["172.18.0.0/16"], &["172.18.0.1"]),
            network("b", &["172.19.0.0/16"], &["172.19.0.1"]),
        ],
        published: vec![published("0.0.0.0", 8080, Protocol::Tcp, "172.18.0.2", 80)],
        host_addresses: hosts.clone(),
        named: Vec::new(),
    };
    let none = Policy {
        networks: Vec::new(),
        published: Vec::new(),
        host_addresses: hosts,
        named: Vec::new(),
    };
    vec![none, one, two, big()]
}
