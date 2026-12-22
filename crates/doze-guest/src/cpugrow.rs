//! vCPUs on demand: the VM has the CPUs the engine gives it (four fifths of the Mac's cores unless a count is set),
//! its kernel brings up a few (`maxcpus=`), and the agent puts the rest online while containers need them (decision 0020). An idle vCPU that is online still wakes a few times a
//! minute for the kernel's own per-CPU work (measured 8 Dec: 18 online vCPUs cost an idle VM 22% more instructions
//! and wakeups than 4); one that is offline does not run at all. `linux/cpuwatch.rs` acts; this is the arithmetic.
//!
//! **Up**: when containers' tasks wait for a CPU (their `cpu.pressure`, `some` 150 ms in a second), every offline CPU at once:
//! a build that saturates 4 CPUs wants all of them, and halving the wait in steps would only slow it.
//! **Down**: when the containers' cgroup has no process left (`cgroup.events`, `populated 0`), back to the CPUs the
//! kernel started with. Both are the kernel's change notices: nothing samples.

use std::collections::BTreeSet;

/// A kernel CPU list (`0-3,8,10-11`), as `/sys/devices/system/cpu/{possible,online}` write it.
#[must_use]
pub fn parse_list(text: &str) -> BTreeSet<u32> {
    let mut cpus = BTreeSet::new();
    for part in text.trim().split(',').filter(|p| !p.is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        if let (Ok(first), Ok(last)) = (first.trim().parse::<u32>(), last.trim().parse::<u32>()) {
            cpus.extend(first..=last.min(first.saturating_add(4096)));
        }
    }
    cpus
}

/// The CPUs to put online: every possible one that is not.
#[must_use]
pub fn to_online(possible: &BTreeSet<u32>, online: &BTreeSet<u32>) -> Vec<u32> {
    possible.difference(online).copied().collect()
}

/// The CPUs to take offline when nothing runs: every online one past the first `keep` (CPU 0 never).
#[must_use]
pub fn to_offline(online: &BTreeSet<u32>, keep: usize) -> Vec<u32> {
    online.iter().copied().skip(keep.max(1)).collect()
}

/// Whether a `cgroup.events` says the cgroup has a process in it.
#[must_use]
pub fn populated(events: &str) -> bool {
    events.lines().any(|line| line.trim() == "populated 1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_lists_are_read_as_the_kernel_writes_them() {
        assert_eq!(parse_list("0-3\n"), (0..4).collect());
        assert_eq!(
            parse_list("0-1,4,6-7"),
            [0, 1, 4, 6, 7].into_iter().collect()
        );
        assert_eq!(parse_list(""), BTreeSet::new());
        assert_eq!(parse_list("x,2"), [2].into_iter().collect());
    }

    #[test]
    fn up_is_every_offline_cpu_and_down_keeps_what_the_kernel_started_with() {
        let possible = parse_list("0-17");
        let online = parse_list("0-3");
        assert_eq!(to_online(&possible, &online), (4..18).collect::<Vec<_>>());
        assert_eq!(to_online(&possible, &possible), Vec::<u32>::new());
        assert_eq!(to_offline(&possible, 4), (4..18).collect::<Vec<_>>());
        assert_eq!(to_offline(&online, 4), Vec::<u32>::new());
        assert_eq!(to_offline(&online, 0), vec![1, 2, 3], "CPU 0 stays");
    }

    #[test]
    fn populated_is_read_from_cgroup_events() {
        assert!(populated("populated 1\nfrozen 0\n"));
        assert!(!populated("populated 0\nfrozen 0\n"));
        assert!(!populated(""));
    }
}
