//! The firewall: the engine's policy as nftables rules (`crate::nft`), replaced whole in one transaction.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};

use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::net::Policy;

use crate::linux::{nftsend, uplink};
use crate::nft::{self, Uplink};

static SEQ: AtomicU32 = AtomicU32::new(1);

/// Replaces the rules with those of `policy`. The uplink is the interface the agent found (or was told of);
/// its addresses are the lease's and whatever the policy says the host has.
pub(super) fn apply(policy: &Policy, uplink: &uplink::State) -> Result<(), Fault> {
    if uplink.interface.is_empty() {
        return Err(Fault::new(
            ErrorCode::Unsupported,
            "this machine has no interface that leads out, so there is nothing to make rules about",
        ));
    }
    let mut addresses: Vec<IpAddr> = uplink
        .lease
        .iter()
        .map(|lease| IpAddr::from(lease.address))
        .collect();
    addresses.extend(
        policy
            .host_addresses
            .iter()
            .filter(|a| !addresses.contains(a))
            .copied()
            .collect::<Vec<_>>(),
    );
    let rules = nft::ruleset(
        policy,
        &Uplink {
            interface: uplink.interface.clone(),
            addresses,
        },
    );
    nftsend::apply(&nft::batch(
        &rules,
        SEQ.fetch_add(1 << 12, Ordering::Relaxed),
    ))
}

/// Removes the rules altogether: the agent is stopping.
pub(super) fn clear() {
    let _ = nftsend::apply(&nft::remove_batch(
        SEQ.fetch_add(1 << 12, Ordering::Relaxed),
    ));
}
