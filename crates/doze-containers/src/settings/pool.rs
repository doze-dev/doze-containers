//! The range new networks take their subnets from: the engine's own, or one a person set because the engine's
//! meets a network of theirs (a VPN that routes 172.17.0.0/16, say). Networks that exist keep their subnets; only
//! the next `docker network create` without a subnet of its own is cut from the range in force.
//!
//! Also here: which of the machine's own ranges (its routing table) the engine's ranges overlap. It is looked up
//! when asked, never kept, and finds nothing rather than failing.

use std::net::IpAddr;

use doze_containers_proto::control::Overlap;
use doze_runspec::net::{Cidr, Pool, default_pools};

/// Where doze's names have their addresses on a Mac (`doze-names`): never a range for containers.
pub const NAMES_RANGE: &str = "198.19.0.0/16";

/// The private IPv4 ranges a pool may be in: RFC 1918, the shared range (RFC 6598) and the benchmarking range
/// (RFC 2544).
const PRIVATE: [&str; 5] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "198.18.0.0/15",
];

/// The longest prefix a range for networks may have: a /20 is sixteen networks of /24.
const SMALLEST: u8 = 20;

fn cidr(text: &str) -> Option<Cidr> {
    text.parse().ok()
}

/// A range a person gave, as kept: its network address and prefix.
///
/// # Errors
/// A sentence: what a range must be.
pub fn parse(text: &str) -> Result<Cidr, String> {
    let range: Cidr = text.trim().parse().map_err(|_| {
        format!("{text:?} is not a range: write it as an address and a prefix, like 10.200.0.0/16")
    })?;
    let range = range.network();
    if !range.is_ipv4() || range.prefix() < 8 || range.prefix() > 24 {
        return Err(format!(
            "{range} cannot be the range for networks: it must be an IPv4 range with a prefix from /8 to /{SMALLEST}"
        ));
    }
    if range.prefix() > SMALLEST {
        let holds = 1u32 << (24 - range.prefix());
        let networks = if holds == 1 { "network" } else { "networks" };
        return Err(format!(
            "{range} is too small to be the range for networks: it gives {holds} {networks} of /24 and at least \
             16 are needed (a Compose project takes one or more each), so a /{SMALLEST} or larger, like \
             10.200.0.0/16"
        ));
    }
    if !PRIVATE
        .iter()
        .filter_map(|p| cidr(p))
        .any(|p| p.covers(&range))
    {
        return Err(format!(
            "{range} is not a private range: use one inside 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, \
             100.64.0.0/10 or 198.18.0.0/15"
        ));
    }
    if cidr(NAMES_RANGE).is_some_and(|names| names.overlaps(&range)) {
        return Err(format!(
            "{range} overlaps {NAMES_RANGE}, where doze's names have their addresses: use another range"
        ));
    }
    Ok(range)
}

/// How a kept range is cut: networks of /16 from a range of /8, /20 from /12, /24 from /16 to /20.
#[must_use]
pub fn pools(range: &Cidr) -> Vec<Pool> {
    vec![Pool {
        base: *range,
        size: range.prefix().saturating_add(8).clamp(16, 24),
    }]
}

/// The engine's own pools: Docker's on a Mac (in the VM), the engine's own on a Linux host
/// (`engine/hosted.rs`).
#[must_use]
pub fn own(hosted: bool) -> Vec<Pool> {
    if hosted {
        crate::engine::host_pools()
    } else {
        default_pools()
    }
}

/// The engine's own range in a word, for a view: where its networks come from first. (A Mac's sixteenth network
/// and later come from 192.168.0.0/16, and a Linux host's from 10.224.0.0/12: one CIDR cannot say both.)
#[must_use]
pub fn own_range(hosted: bool) -> &'static str {
    if hosted {
        "10.208.0.0/12"
    } else {
        "172.16.0.0/12"
    }
}

/// The ranges new networks come from first: the kept one, or the engine's own without the range it only falls
/// back to (192.168.0.0/16 holds most home networks, and says nothing until a network is cut from it).
#[must_use]
pub fn in_force(kept: Option<&str>, hosted: bool) -> Vec<Cidr> {
    if let Some(range) = kept.and_then(|k| parse(k).ok()) {
        return vec![range];
    }
    let own = own(hosted);
    let first = own.first().map(|p| p.size);
    own.iter()
        .filter(|p| Some(p.size) == first)
        .map(|p| p.base)
        .collect()
}

/// A range of the machine's and the interface it goes out of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The range.
    pub subnet: Cidr,
    /// The interface, as the system names it.
    pub interface: String,
}

/// The machine's IPv4 ranges: its routing table without the default route, routes to single hosts, loopback,
/// link-local and multicast, and (on a Linux host) the engine's own bridges. Empty when it cannot be read.
#[must_use]
pub fn machine() -> Vec<Route> {
    if cfg!(target_os = "macos") {
        let limit = std::time::Duration::from_secs(2);
        crate::util::said_within("/usr/sbin/netstat", &["-rn", "-f", "inet"], limit)
            .map(|table| parse_netstat(&table))
            .unwrap_or_default()
    } else {
        crate::host::route_table()
            .into_iter()
            .filter(|(_, subnet)| worth_telling(subnet))
            .map(|(interface, subnet)| Route { subnet, interface })
            .collect()
    }
}

fn worth_telling(subnet: &Cidr) -> bool {
    let IpAddr::V4(address) = subnet.address() else {
        return false;
    };
    subnet.prefix() > 0
        && subnet.prefix() < 32
        && !address.is_loopback()
        && !address.is_link_local()
        && !address.is_multicast()
        && !address.is_broadcast()
}

/// macOS writes a destination as short as it can: `10.8/16`, `192.168.1` (three octets: a /24), `127` (a /8).
fn destination(text: &str) -> Option<Cidr> {
    let (address, prefix) = match text.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix.parse::<u8>().ok()?)),
        None => (text, None),
    };
    let octets: Vec<u8> = address
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    if octets.is_empty() || octets.len() > 4 {
        return None;
    }
    let mut four = [0u8; 4];
    for (to, from) in four.iter_mut().zip(&octets) {
        *to = *from;
    }
    let prefix = prefix.unwrap_or(u8::try_from(octets.len() * 8).unwrap_or(32));
    Cidr::new(IpAddr::from(four), prefix).map(|c| c.network())
}

/// `netstat -rn -f inet` on macOS: `Destination Gateway Flags Netif [Expire]` under a header.
#[must_use]
pub fn parse_netstat(table: &str) -> Vec<Route> {
    let mut all: Vec<Route> = Vec::new();
    for line in table.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (Some(dest), Some(flags), Some(interface)) =
            (fields.first(), fields.get(2), fields.get(3))
        else {
            continue;
        };
        // H: a route to one host. The interface's own subnet has a route of its own.
        if flags.contains('H') || interface.starts_with("lo") {
            continue;
        }
        let Some(subnet) = destination(dest).filter(worth_telling) else {
            continue;
        };
        let route = Route {
            subnet,
            interface: (*interface).to_owned(),
        };
        if !all.contains(&route) {
            all.push(route);
        }
    }
    all
}

/// Which of the machine's ranges overlap one of `ranges`, each once.
#[must_use]
pub fn overlaps(ranges: &[Cidr], machine: &[Route]) -> Vec<Overlap> {
    let mut all: Vec<Overlap> = Vec::new();
    for route in machine {
        if !ranges.iter().any(|r| r.overlaps(&route.subnet)) {
            continue;
        }
        let overlap = Overlap {
            subnet: route.subnet.to_string(),
            interface: route.interface.clone(),
        };
        if !all.contains(&overlap) {
            all.push(overlap);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "Routing tables\n\nInternet:\n\
Destination        Gateway            Flags               Netif Expire\n\
default            192.168.29.1       UGScg                 en0       \n\
10.8/16            10.8.0.1           UGSc                utun4       \n\
127                127.0.0.1          UCS                   lo0       \n\
127.0.0.1          127.0.0.1          UH                    lo0       \n\
169.254            link#15            UCS                   en0      !\n\
172.17.4/24        172.17.4.1         UGSc                utun4       \n\
192.168.29         link#15            UCS                   en0      !\n\
192.168.29.1/32    link#15            UCS                   en0      !\n\
192.168.29.1       a8:88:1f:93:2f:97  UHLWIir               en0   1193\n\
192.168.64         link#29            UC              bridge100      !\n\
198.19.0/17        utun0              USc                 utun0       \n\
224.0.0/4          link#15            UmCS                  en0      !\n\
255.255.255.255/32 link#15            UCS                   en0      !\n";

    fn c(text: &str) -> Cidr {
        text.parse().unwrap()
    }

    #[test]
    fn a_range_is_private_ipv4_between_8_and_20_and_off_the_names() {
        assert_eq!(parse("10.200.0.0/16").unwrap(), c("10.200.0.0/16"));
        assert_eq!(parse(" 10.200.3.9/16 ").unwrap(), c("10.200.0.0/16"));
        assert_eq!(parse("100.64.0.0/10").unwrap(), c("100.64.0.0/10"));
        assert_eq!(parse("198.18.0.0/16").unwrap(), c("198.18.0.0/16"));
        assert_eq!(parse("192.168.80.0/20").unwrap(), c("192.168.80.0/20"));
        for (bad, why) in [
            ("10.200.0.0", "is not a range"),
            ("ten/16", "is not a range"),
            ("10.200.0.0/25", "from /8 to /20"),
            ("10.0.0.0/7", "from /8 to /20"),
            (
                "10.200.0.0/21",
                "gives 8 networks of /24 and at least 16 are needed",
            ),
            ("192.168.80.0/24", "gives 1 network of /24"),
            ("fd00::/16", "IPv4"),
            ("8.8.0.0/16", "is not a private range"),
            ("172.32.0.0/16", "is not a private range"),
            ("198.19.0.0/20", "doze's names"),
            ("198.18.0.0/15", "doze's names"),
        ] {
            let said = parse(bad).unwrap_err();
            assert!(said.contains(why), "{bad}: {said}");
        }
    }

    #[test]
    fn a_kept_range_is_cut_into_networks_of_a_useful_size() {
        let size = |text: &str| pools(&c(text)).first().unwrap().size;
        assert_eq!(size("10.0.0.0/8"), 16);
        assert_eq!(size("100.64.0.0/12"), 20);
        assert_eq!(size("10.200.0.0/16"), 24);
        assert_eq!(size("10.200.0.0/20"), 24);
    }

    #[test]
    fn the_range_in_force_is_the_kept_one_or_the_engines_first() {
        assert_eq!(in_force(Some("10.200.0.0/16"), false), [c("10.200.0.0/16")]);
        let mac = in_force(None, false);
        assert!(mac.contains(&c("172.17.0.0/16")) && mac.contains(&c("172.28.0.0/14")));
        assert!(
            !mac.contains(&c("192.168.0.0/16")),
            "the fallback is not told"
        );
        assert_eq!(in_force(None, true), [c("10.208.0.0/12")]);
        assert!(c(own_range(false)).covers(&c("172.31.0.0/16")));
        assert_eq!(c(own_range(true)), c("10.208.0.0/12"));
    }

    #[test]
    fn a_macs_routing_table_gives_its_ranges_and_their_interfaces() {
        let routes = parse_netstat(MAC);
        let said: Vec<String> = routes
            .iter()
            .map(|r| format!("{} {}", r.subnet, r.interface))
            .collect();
        assert_eq!(
            said,
            [
                "10.8.0.0/16 utun4",
                "172.17.4.0/24 utun4",
                "192.168.29.0/24 en0",
                "192.168.64.0/24 bridge100",
                "198.19.0.0/17 utun0",
            ]
        );
        assert!(parse_netstat("").is_empty() && parse_netstat("nonsense\na b c d\n").is_empty());
    }

    #[test]
    fn an_overlap_names_the_machines_range_and_whose_it_is() {
        let machine = parse_netstat(MAC);
        let found = overlaps(&in_force(None, false), &machine);
        assert_eq!(
            found,
            [Overlap {
                subnet: "172.17.4.0/24".into(),
                interface: "utun4".into()
            }]
        );
        assert!(overlaps(&[c("10.200.0.0/16")], &machine).is_empty());
        let wide = overlaps(&[c("10.0.0.0/8")], &machine);
        assert_eq!(wide.len(), 1);
        assert_eq!(wide[0].subnet, "10.8.0.0/16");
    }
}
