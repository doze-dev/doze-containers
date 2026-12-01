//! What the engine does differently on a Linux host (`Config::hosted`): its networks must not clash with the
//! host's own or with Docker's, a container's host gateway is the default bridge's address and not a VM's
//! router, the host's resolvers are read from the host, layers are named by their host paths, and a published
//! port is carried straight to the container's address.

use std::net::IpAddr;

use doze_runspec::net::{Cidr, NetState, Network, OPT_BRIDGE_NAME, Pool, Subnet};

/// The default bridge's device on a Linux host (Docker's is `docker0`).
pub const HOST_BRIDGE: &str = "dzc0";
/// The prefix of every other network's bridge on a Linux host (Docker's is `br-`): `dz-` and 12 characters of
/// the id, 15 in all, an interface name's limit.
pub const HOST_BRIDGE_PREFIX: &str = "dz-";

/// The pools networks are cut from on a Linux host: 10.208.0.0/12 in /16s (the default bridge takes the first
/// that no host route overlaps), then 10.224.0.0/12 in /20s. Neither Docker (172.17-31 and 192.168) nor Podman
/// (10.88, 10.89) uses these by default, so the engine's bridges and theirs do not meet on one machine.
#[must_use]
pub(crate) fn host_pools() -> Vec<Pool> {
    [("10.208.0.0/12", 16), ("10.224.0.0/12", 20)]
        .iter()
        .filter_map(|(base, size)| base.parse().ok().map(|base| Pool { base, size: *size }))
        .collect()
}

/// The bridge device a new network gets on a Linux host when its request names none.
#[must_use]
pub(crate) fn bridge_for(id: &str) -> String {
    format!(
        "{HOST_BRIDGE_PREFIX}{}",
        id.chars().take(12).collect::<String>()
    )
}

/// Moves the default bridge of a fresh state (Docker's `docker0`, 172.17.0.0/16) to the host's own name and the
/// first /16 of [`host_pools`] that no route of the host overlaps. A bridge already moved is left as it is, so
/// its addresses stay what containers and users have seen. Says whether anything changed.
pub(crate) fn localize_default_bridge(state: &mut NetState, routes: &[Cidr]) -> bool {
    let Some(bridge) = state.networks.iter_mut().find(|n| n.is_default_bridge()) else {
        return false;
    };
    if bridge.bridge_name() != "docker0" {
        return false;
    }
    let free = host_pools().first().and_then(|pool| {
        (0u128..16).find_map(|n| {
            let address = pool.base.nth(n << 16)?;
            let subnet = Cidr::new(address, 16)?;
            (!routes.iter().any(|r| r.overlaps(&subnet))).then_some(subnet)
        })
    });
    let Some(subnet) = free else {
        return false;
    };
    let Some(gateway) = subnet.nth(1) else {
        return false;
    };
    bridge.ipv4 = Some(Subnet {
        subnet,
        gateway,
        ip_range: None,
        aux_addresses: std::collections::BTreeMap::new(),
    });
    bridge
        .options
        .insert(OPT_BRIDGE_NAME.to_owned(), HOST_BRIDGE.to_owned());
    true
}

/// The default bridge's gateway: what `host-gateway` and `host.docker.internal` are on a Linux host (the host
/// itself, as a container on that bridge reaches it).
#[must_use]
pub(crate) fn host_gateway(state: &NetState) -> Option<IpAddr> {
    state
        .networks
        .iter()
        .find(|n| n.is_default_bridge())
        .and_then(|n: &Network| n.ipv4.as_ref().map(|s| s.gateway))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cidr(text: &str) -> Cidr {
        text.parse().unwrap()
    }

    #[test]
    fn the_default_bridge_moves_off_dockers_name_and_range_once() {
        let mut state = NetState::new();
        assert!(localize_default_bridge(
            &mut state,
            &[cidr("192.168.5.0/24")]
        ));
        let bridge = state
            .networks
            .iter()
            .find(|n| n.is_default_bridge())
            .unwrap();
        assert_eq!(bridge.bridge_name(), HOST_BRIDGE);
        assert_eq!(bridge.ipv4.as_ref().unwrap().subnet, cidr("10.208.0.0/16"));
        assert_eq!(host_gateway(&state), Some("10.208.0.1".parse().unwrap()));
        // Once moved, it stays where it is, whatever the routes now say.
        assert!(!localize_default_bridge(
            &mut state,
            &[cidr("10.208.0.0/16")]
        ));
        assert_eq!(host_gateway(&state), Some("10.208.0.1".parse().unwrap()));
    }

    #[test]
    fn a_range_the_host_routes_already_is_passed_over() {
        let mut state = NetState::new();
        let routes = [cidr("10.208.0.0/15"), cidr("10.0.0.0/8").network()];
        // 10.0.0.0/8 covers every pool: nothing is free, and the bridge is left alone.
        assert!(!localize_default_bridge(&mut state, &routes));
        let mut state = NetState::new();
        assert!(localize_default_bridge(
            &mut state,
            &[cidr("10.208.0.0/15")]
        ));
        assert_eq!(
            state.networks[0].ipv4.as_ref().unwrap().subnet,
            cidr("10.210.0.0/16")
        );
    }

    #[test]
    fn host_bridges_fit_an_interface_name() {
        let name = bridge_for("0123456789abcdef0123");
        assert_eq!(name, "dz-0123456789ab");
        assert!(name.len() <= 15);
        assert!(crate::host::is_ours(&name) && crate::host::is_ours(HOST_BRIDGE));
        assert!(!crate::host::is_ours("docker0") && !crate::host::is_ours("br-0123456789ab"));
    }
}
