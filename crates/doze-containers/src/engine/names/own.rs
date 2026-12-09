//! A container's own TCP ports at its name, and the ones that stay the front door's.

use doze_runspec::Protocol;
use doze_runspec::net::Published;

/// The ports the front door answers at every name: http and https by name go to it, and it finds the web port. A
/// container's own 80 or 443 at its name would take them from it (on a Mac the name's address is its own), so that
/// `http://tls.containers.doze` reached an exposed port 80 nothing listened on (9 Dec).
pub(crate) const FRONT_DOOR_PORTS: [u16; 2] = [80, 443];

/// The container's own TCP ports to reach at its name: those it exposes and those it publishes, each once, except
/// one a published port of the same number already answers for. Not all are listened for at the name
/// ([`FRONT_DOOR_PORTS`]).
pub(super) fn own_ports(published: &[Published], exposed: &[u16]) -> Vec<u16> {
    let held_on_mac = |p: u16| {
        published
            .iter()
            .any(|b| b.protocol == Protocol::Tcp && b.host_port == p && b.host_ip.is_unspecified())
    };
    let mut ports: Vec<u16> = exposed
        .iter()
        .copied()
        .chain(
            published
                .iter()
                .filter(|p| p.protocol == Protocol::Tcp)
                .map(|p| p.container_port),
        )
        .filter(|p| !held_on_mac(*p))
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}
