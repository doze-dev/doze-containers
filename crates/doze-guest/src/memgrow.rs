//! Memory on demand: the VM has a high ceiling of memory, but its kernel is started with a part of it (`mem=`) and
//! the agent adds the rest in blocks while containers need it (decision 0020). Everything about how much and when
//! is decided here, pure, so it is tested on any system; `linux/memwatch.rs` reads the numbers and acts.
//!
//! **Why not start with all of it.** The kernel keeps 64 bytes of `struct page` for every 4 KiB of memory it knows,
//! and writes them at boot: 16 MiB a GiB, held on the Mac from the first moment whatever the guest uses (measured
//! 8 Dec: a fresh VM's footprint 93 MiB at 2 GiB, 220 at 8, 381 at 16, 563 at 24). Memory added later costs its
//! `struct page` only when it is added.
//!
//! **When.** The containers' cgroup (`/sys/fs/cgroup/doze`) has `memory.high` just under the memory the kernel has
//! now. Crossing it makes the kernel reclaim from the containers (their page cache first) and count a `high` event
//! in `memory.events`, which wakes the agent (no sampling loop). The agent then adds memory only if what the
//! containers hold that cannot be reclaimed (anonymous memory, shared memory, the kernel's for them) leaves less than
//! [`HEADROOM`] free: page cache alone never grows the VM, it is reclaimed. A container that allocates faster than
//! the agent answers is slowed by the kernel at `memory.high`, not killed.
//!
//! **Never back.** Added memory stays online until the VM sleeps: taking a block offline would not give the Mac its
//! pages (Virtualization.framework frees a page only when the balloon takes it and macOS has compressed it), so it
//! would only cost a migration. What returns memory is the balloon (`engine/reclaim.rs`) and the VM's sleep.

use std::collections::BTreeSet;

/// What the kernel and the agent keep outside the containers' cgroup: `memory.high` is this much under what the
/// kernel has (a fresh guest uses about 50 to 90 MiB outside it; the rest is room for the page cache of the agent's
/// own reads and its buffers).
pub const GUEST_OWN: u64 = 256 << 20;

/// What the containers may still take without the VM growing, once it has grown: added with every step.
pub const HEADROOM: u64 = 1 << 30;

/// The RAM the firmware describes: a device tree's `reg` property of a memory node with two cells of address and two
/// of size, big-endian, as Virtualization.framework writes it. Pairs with a size of 0 are left out.
#[must_use]
pub fn ram_ranges(reg: &[u8]) -> Vec<(u64, u64)> {
    reg.as_chunks::<16>()
        .0
        .iter()
        .map(|pair| {
            let (address, size) = pair.split_at(8);
            let cell = |part: &[u8]| part.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
            (cell(address), cell(size))
        })
        .filter(|(_, size)| *size > 0)
        .collect()
}

/// The start of every whole `block` within `ranges` that is not among `present` (block numbers, as the kernel names
/// them in `/sys/devices/system/memory/memoryN`), lowest first: what can still be added.
#[must_use]
pub fn absent_blocks(ranges: &[(u64, u64)], block: u64, present: &BTreeSet<u64>) -> Vec<u64> {
    if block == 0 {
        return Vec::new();
    }
    let mut absent = Vec::new();
    for &(address, size) in ranges {
        let first = address.div_ceil(block);
        let end = address.saturating_add(size) / block;
        absent.extend(
            (first..end)
                .filter(|n| !present.contains(n))
                .map(|n| n * block),
        );
    }
    absent
}

/// How many blocks to add when the containers hold `held` bytes that cannot be reclaimed and the kernel has `online`:
/// enough to leave [`GUEST_OWN`] and [`HEADROOM`] above `held`, none while that is already so.
#[must_use]
pub fn blocks_wanted(online: u64, held: u64, block: u64) -> u64 {
    if block == 0 {
        return 0;
    }
    let want = held.saturating_add(GUEST_OWN).saturating_add(HEADROOM / 2);
    if online >= want {
        return 0;
    }
    held.saturating_add(GUEST_OWN)
        .saturating_add(HEADROOM)
        .saturating_sub(online)
        .div_ceil(block)
}

/// What the containers' `memory.high` is set to with `online` bytes in the kernel: [`GUEST_OWN`] under it while more
/// can be added (so that the kernel says when the containers come near), no limit once nothing more can (the
/// ceiling is then the VM's, and a container past it meets the kernel's out-of-memory killer, which the engine
/// says in words).
#[must_use]
pub fn high(online: u64, can_grow: bool) -> Option<u64> {
    can_grow.then(|| online.saturating_sub(GUEST_OWN))
}

/// What a container's cgroup holds that reclaim cannot take: from `memory.stat`, `anon` plus `shmem` plus `kernel`.
#[must_use]
pub fn held(stat: &str) -> u64 {
    let value = |key: &str| {
        stat.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    value("anon") + value("shmem") + value("kernel")
}

/// `MemTotal` of `/proc/meminfo`, in bytes: what the kernel has now, added blocks included.
#[must_use]
pub fn mem_total(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib << 10)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;
    const BLOCK: u64 = 128 * MIB;

    #[test]
    fn the_ram_of_a_device_tree_is_read_as_virtualization_framework_writes_it() {
        // memory@70000000 { reg = <0x0 0x70000000 0x6 0xc0000000>; }: 27 GiB from 0x7000_0000.
        let reg = [0, 0, 0, 0, 0x70, 0, 0, 0, 0, 0, 0, 6, 0xc0, 0, 0, 0];
        assert_eq!(ram_ranges(&reg), [(0x7000_0000, 27 << 30)]);
        assert_eq!(ram_ranges(&reg[..15]), [], "a short property says nothing");
    }

    #[test]
    fn the_blocks_not_yet_added_are_the_ones_past_what_the_kernel_was_started_with() {
        let ranges = [(0x7000_0000, 1 << 30)];
        // Started with 512 MiB: blocks 14 to 17 (0x7000_0000 / 128 MiB = 14) are present.
        let present: BTreeSet<u64> = (14..18).collect();
        let absent = absent_blocks(&ranges, BLOCK, &present);
        assert_eq!(absent, [18 * BLOCK, 19 * BLOCK, 20 * BLOCK, 21 * BLOCK]);
        assert!(absent_blocks(&ranges, BLOCK, &(14..22).collect()).is_empty());
        assert!(absent_blocks(&ranges, 0, &present).is_empty());
        // A range that does not start or end on a block's edge gives only its whole blocks.
        assert_eq!(
            absent_blocks(&[(BLOCK / 2, 3 * BLOCK)], BLOCK, &BTreeSet::new()),
            [BLOCK, 2 * BLOCK]
        );
    }

    #[test]
    fn the_vm_grows_for_what_cannot_be_reclaimed_and_never_for_page_cache() {
        let online = 2048 * MIB;
        // Little held, whatever the cache: nothing.
        assert_eq!(blocks_wanted(online, 200 * MIB, BLOCK), 0);
        // Held up to the point where half the headroom is left: still nothing.
        assert_eq!(
            blocks_wanted(online, online - GUEST_OWN - HEADROOM / 2, BLOCK),
            0
        );
        // Past it: enough for the whole headroom again.
        let held = 1900 * MIB;
        let wanted = blocks_wanted(online, held, BLOCK);
        assert!(online + wanted * BLOCK >= held + GUEST_OWN + HEADROOM);
        assert!(online + (wanted - 1) * BLOCK < held + GUEST_OWN + HEADROOM);
        assert_eq!(blocks_wanted(online, held, 0), 0);
    }

    #[test]
    fn memory_high_sits_under_what_the_kernel_has_until_there_is_nothing_left_to_add() {
        assert_eq!(high(2048 * MIB, true), Some(2048 * MIB - GUEST_OWN));
        assert_eq!(high(2048 * MIB, false), None);
        assert_eq!(high(100 * MIB, true), Some(0));
    }

    #[test]
    fn what_cannot_be_reclaimed_is_read_from_memory_stat() {
        let stat =
            "anon 1048576\nfile 9999999\nkernel 4096\nkernel_stack 100\nshmem 2048\nanon_thp 0\n";
        assert_eq!(held(stat), 1_048_576 + 4096 + 2048);
        assert_eq!(held(""), 0);
        let meminfo = "MemTotal:        2014532 kB\nMemFree:  100 kB\n";
        assert_eq!(mem_total(meminfo), Some(2_014_532 << 10));
        assert_eq!(mem_total("MemFree: 1 kB"), None);
    }
}
