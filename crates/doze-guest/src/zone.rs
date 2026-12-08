//! The doze zone's addresses on a Mac, as a container in the VM reaches them.
//!
//! On a Mac every `.doze` name has an address of its own in 198.19.0.0/17 (doze's `doze-names`, `pool.rs`: the
//! `VIRTUAL` block). The block is routed to doze's network daemon on the Mac, which answers only the Mac's own
//! connections: it translates a packet whose source is its interface's address and drops any other. A container's
//! connection that leaves the VM through the NAT keeps the VM's address as its source, so it was dropped and the
//! container waited until its connect timed out. The agent therefore carries a container's TCP connection to the
//! block through the helper (`linux/net/hostloop.rs`), which connects from the Mac itself, as a program on the Mac
//! does.
//!
//! The block here and doze's are held equal by a test in the engine (`doze-containers`, `tests/names.rs`).

use std::net::Ipv4Addr;

/// The first address of the block.
pub const NET: Ipv4Addr = Ipv4Addr::new(198, 19, 0, 0);
/// The block's prefix length.
pub const PREFIX: u8 = 17;

/// Whether `ip` is in the block.
#[must_use]
pub fn contains(ip: Ipv4Addr) -> bool {
    let mask = u32::MAX << (32 - u32::from(PREFIX));
    u32::from(ip) & mask == u32::from(NET)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_is_the_lower_half_of_198_19() {
        assert!(contains(Ipv4Addr::new(198, 19, 0, 2)));
        assert!(contains(Ipv4Addr::new(198, 19, 83, 116)));
        assert!(contains(Ipv4Addr::new(198, 19, 127, 254)));
        for outside in [
            Ipv4Addr::new(198, 19, 128, 1),
            Ipv4Addr::new(198, 19, 248, 1),
            Ipv4Addr::new(198, 18, 0, 1),
            Ipv4Addr::new(192, 168, 64, 1),
            Ipv4Addr::LOCALHOST,
        ] {
            assert!(!contains(outside), "{outside}");
        }
    }
}
