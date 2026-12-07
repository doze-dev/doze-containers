//! The last boot's lease, on the VM's interface before the Mac's DHCP server answers.
//!
//! The Mac's side of a new VM's network answers nothing for its first 130 to 260 ms, and a container started at
//! once after a boot (about 100 ms in) had no route out until the lease came: its first connection failed at
//! once ("Network unreachable"; `apk add` said "Permission denied", on every boot of a VM that slept). The Mac
//! gives the same address and router boot after boot, so the engine names the last ones on the kernel's command
//! line, and the interface has them from the first moment. A packet sent before the Mac's side answers then
//! waits in the kernel's queue for the router's hardware address (it is not lost), and the router is asked for
//! it every 20 ms instead of every second until the lease arrives; measured on a real Mac, a connection begun
//! at 0.10 s after the boot is made by 0.18 to 0.20 s. DHCP then runs as before, and a lease that differs
//! replaces the hint.

use std::net::Ipv4Addr;

use crate::dhcp::Lease;

/// The lease named on the kernel's command line as `doze.uplink=ADDRESS/PREFIX,ROUTER`; none when the word is
/// absent or is not that.
pub(super) fn from_cmdline(line: &str) -> Option<Lease> {
    let word = line
        .split_whitespace()
        .find_map(|w| w.strip_prefix("doze.uplink="))?;
    let (cidr, router) = word.split_once(',')?;
    let (address, prefix) = cidr.split_once('/')?;
    let address: Ipv4Addr = address.parse().ok()?;
    let prefix: u8 = prefix.parse().ok().filter(|p| (1..=30).contains(p))?;
    let router: Ipv4Addr = router.parse().ok()?;
    Some(Lease {
        address,
        prefix,
        router: Some(router),
        dns: Vec::new(),
        server: router,
        lease_seconds: 0,
        renew_seconds: 0,
        mtu: None,
    })
}

/// How the interface asks for a neighbour's hardware address: every 20 ms for up to 2 s while the hint stands
/// in for the lease, then the kernel's own (every second, three times).
pub(super) fn probe_fast(interface: &str, fast: bool) {
    let dir = format!("/proc/sys/net/ipv4/neigh/{interface}");
    let (every_ms, tries) = if fast { ("20", "100") } else { ("1000", "3") };
    let _ = std::fs::write(format!("{dir}/retrans_time_ms"), every_ms);
    let _ = std::fs::write(format!("{dir}/mcast_solicit"), tries);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::from_cmdline;

    #[test]
    fn the_word_gives_the_address_prefix_and_router() {
        let line = "console=hvc0 rdinit=/init quiet doze.uplink=192.168.64.32/24,192.168.64.1 swiotlb=noforce";
        let lease = from_cmdline(line).unwrap();
        assert_eq!(lease.address.to_string(), "192.168.64.32");
        assert_eq!(lease.prefix, 24);
        assert_eq!(lease.router.unwrap().to_string(), "192.168.64.1");
    }

    #[test]
    fn anything_else_is_no_hint() {
        for line in [
            "console=hvc0",
            "doze.uplink=",
            "doze.uplink=192.168.64.32/24",
            "doze.uplink=192.168.64.32,192.168.64.1",
            "doze.uplink=192.168.64.32/0,192.168.64.1",
            "doze.uplink=192.168.64.32/33,192.168.64.1",
            "doze.uplink=fd00::2/64,fd00::1",
            "doze.uplink=192.168.64.32/24,router",
        ] {
            assert!(from_cmdline(line).is_none(), "{line}");
        }
    }
}
