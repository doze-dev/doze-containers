//! In the VM, what the DNS server answers about the Mac itself, and its server in the VM's own namespace.

use std::io;
use std::net::Ipv4Addr;
use std::os::fd::BorrowedFd;

use doze_runspec::net::{DnsView, Query, Rcode, Record, RecordData, TTL, build_response};

use super::sockets::Space;
use super::{Server, hostdns, uplink};

/// The names containers know the Mac by (the engine's `net::HOST_NAMES`), which every container's hosts file
/// gives as the router. BuildKit's RUN steps have hosts files of BuildKit's own, so they ask the DNS server.
const MAC_NAMES: [&str; 3] = [
    "host.docker.internal",
    "gateway.docker.internal",
    "host.containers.internal",
];

/// With the road to the Mac (`router`), a question for one of the Mac's names: the router for A, no records for any
/// other type. `None` for any other name, or without the road.
pub(super) fn mac_name(query: &Query, router: Option<Ipv4Addr>, limit: usize) -> Option<Vec<u8>> {
    let router = router?;
    let name = query.name.strip_suffix('.').unwrap_or(&query.name);
    if !MAC_NAMES.iter().any(|n| n.eq_ignore_ascii_case(name)) || query.qclass != 1 {
        return None;
    }
    let records = if query.qtype == 1 {
        vec![Record {
            ttl: TTL,
            data: RecordData::A(router),
        }]
    } else {
        Vec::new()
    };
    Some(build_response(query, Rcode::NoError, &records, limit))
}

impl Server {
    /// In the VM, the server for `--network host` containers, in the VM's own namespace (`netns`, the agent's):
    /// what they send to 127.0.0.11:53 or the router's port 53 is answered as a container's questions are (the
    /// Mac's resolver), and their TCP to the router and to the zone takes the road to the Mac (`hostloop`). The
    /// agent's own sockets are marked and pass (`marked`). `None` outside the VM (no helper, no router).
    pub(crate) fn start_vm(
        netns: BorrowedFd<'_>,
        uplink: uplink::Shared,
    ) -> Option<io::Result<Self>> {
        hostdns::host()?;
        uplink::router(&uplink)?;
        let view = DnsView {
            forward: true,
            ..DnsView::default()
        };
        Some(Self::start_in(netns, view, uplink, &[], Space::Vm))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(name: &str, qtype: u16) -> Query {
        let mut packet = vec![0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            packet.push(label.len() as u8);
            packet.extend(label.bytes());
        }
        packet.extend([0, 0, qtype as u8, 0, 1]);
        doze_runspec::net::parse_query(&packet).unwrap()
    }

    const ROUTER: Ipv4Addr = Ipv4Addr::new(192, 168, 64, 1);

    #[test]
    fn the_macs_names_are_the_router_with_the_road_and_nothing_without_it() {
        let answer = mac_name(&query("Host.Docker.Internal", 1), Some(ROUTER), 512).unwrap();
        assert_eq!(answer[answer.len() - 4..], [192, 168, 64, 1]);
        assert_eq!(answer[6..8], [0, 1], "one answer");
        let aaaa = mac_name(&query("host.containers.internal", 28), Some(ROUTER), 512).unwrap();
        assert_eq!(aaaa[6..8], [0, 0], "no records, no error");
        assert_eq!(aaaa[3] & 0x0f, 0);
        assert!(mac_name(&query("host.docker.internal", 1), None, 512).is_none());
        assert!(mac_name(&query("example.com", 1), Some(ROUTER), 512).is_none());
        assert!(mac_name(&query("docker.internal", 1), Some(ROUTER), 512).is_none());
    }
}
