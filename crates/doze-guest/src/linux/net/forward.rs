//! The firewall: the engine's policy as nftables rules (`crate::nft`), replaced whole in one transaction.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};

use doze_containers_proto::Fault;
use doze_runspec::net::Policy;

use crate::linux::{nftsend, uplink};
use crate::nft::{self, Uplink};

/// The name the rules give the way out when there is none (at most 15 bytes, like any interface name).
const NO_UPLINK: &str = "doze-no-uplink";

static SEQ: AtomicU32 = AtomicU32::new(1);

/// Replaces the rules with those of `policy`. The uplink is the interface the agent found (or was told of);
/// its addresses are the lease's and whatever the policy says the host has.
pub(super) fn apply(policy: &Policy, uplink: &uplink::State) -> Result<(), Fault> {
    // A VM with no network device still has networks, and their isolation is the rules' as much as ever; the
    // rules about the way out then name an interface no device has, and match nothing.
    let interface = if uplink.interface.is_empty() {
        NO_UPLINK.to_owned()
    } else {
        uplink.interface.clone()
    };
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
    let uplink = Uplink {
        interface,
        addresses,
    };
    if !crate::linux::on_host() {
        let rules = nft::ruleset(policy, &uplink);
        return nftsend::apply(&nft::batch(
            &rules,
            SEQ.fetch_add(1 << 12, Ordering::Relaxed),
        ));
    }
    let rules = nft::ruleset_host(policy, &uplink);
    nftsend::apply(&nft::batch(
        &rules,
        SEQ.fetch_add(1 << 12, Ordering::Relaxed),
    ))?;
    ports(policy);
    Ok(())
}

static PORTS_REFUSED: std::sync::Once = std::sync::Once::new();

/// On a host, the published ports as the kernel's translation (`nft::ports_host`). A kernel that refuses the
/// table (no `nft_fib_ipv4`, no NAT) is said once, the table is taken away, and the engine's listeners carry
/// every connection (they hear what no rule translates).
fn ports(policy: &Policy) {
    let rules = nft::ports_host(policy);
    let applied = nftsend::apply(&nft::batch(
        &rules,
        SEQ.fetch_add(1 << 12, Ordering::Relaxed),
    ));
    if let Err(fault) = applied {
        PORTS_REFUSED.call_once(|| {
            crate::linux::log(&format!(
                "published ports go through the engine's relay: the kernel refused their translation ({})",
                fault.message
            ));
        });
        let _ = nftsend::apply(&nft::remove_family_batch(
            nft::PORTS_TABLE,
            true,
            SEQ.fetch_add(1 << 12, Ordering::Relaxed),
        ));
    }
}

/// Removes the rules altogether: the agent is stopping.
pub(super) fn clear() {
    if crate::linux::on_host() {
        let _ = nftsend::apply(&nft::remove_family_batch(
            nft::PORTS_TABLE,
            true,
            SEQ.fetch_add(1 << 12, Ordering::Relaxed),
        ));
        let _ = nftsend::apply(&nft::remove_table_batch(
            nft::HOST_TABLE,
            SEQ.fetch_add(1 << 12, Ordering::Relaxed),
        ));
        return;
    }
    let _ = nftsend::apply(&nft::remove_table_batch(
        nft::TABLE,
        SEQ.fetch_add(1 << 12, Ordering::Relaxed),
    ));
}
