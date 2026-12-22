//! How big the VM is on this Mac, unless told (decision 0020): four fifths of the cores, and a memory ceiling of most
//! of the Mac's memory, of which the kernel starts with [`BOOT_MB`] and is given the rest as containers need it (the agent's
//! `memgrow`). A vCPU with nothing to run costs the Mac nothing; memory the guest has not touched costs nothing either,
//! and memory it was never given costs not even its `struct page`.

/// The memory the VM's kernel starts with, in MiB: what the engine's VM had before memory came on demand, and a fresh
/// VM's footprint stays what it was then (93 MiB measured, 8 Dec).
pub const BOOT_MB: u32 = 2048;

/// The CPUs the VM's kernel brings up: what the VM had before every core came on demand (an online vCPU that idles
/// still wakes for the kernel's per-CPU work; one that is offline does not run).
pub const BOOT_CPUS: u32 = 4;

/// What macOS and the person's own programs keep at the least, in MiB, whatever the Mac's size.
const MAC_KEEPS_MB: u64 = 4096;

/// The VM's memory ceiling for a Mac with `ram_bytes`: all of it but a quarter (at least 4 GiB) for macOS and the
/// person's programs, in whole 128 MiB blocks (the size the agent adds memory in), and never under [`BOOT_MB`].
#[must_use]
pub fn ceiling_mb(ram_bytes: u64) -> u32 {
    let ram_mb = ram_bytes >> 20;
    let keep = (ram_mb / 4).max(MAC_KEEPS_MB);
    let ceiling = ram_mb.saturating_sub(keep) / 128 * 128;
    u32::try_from(ceiling).unwrap_or(u32::MAX).max(BOOT_MB)
}

/// The CPUs the engine gives its VM on a machine with `machine` cores when no count is kept: four fifths of them,
/// rounded down, and never less than 1 (18 cores give 14, 8 give 6, 2 give 1). The fifth left is for macOS and
/// the person's own programs under a container that uses every CPU it has. A count a person sets may still be
/// anything from 1 to every core.
#[must_use]
pub fn auto_cpus(machine: u32) -> u32 {
    u32::try_from(u64::from(machine) * 4 / 5)
        .unwrap_or(machine)
        .max(1)
}

/// The Mac's memory (`sysctl hw.memsize`), asked once when the daemon starts; `None` if it does not answer.
#[must_use]
pub fn mac_memory_bytes() -> Option<u64> {
    let out = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// The machine's memory in MiB: the Mac's (`sysctl`), or a Linux host's (`/proc/meminfo`); 0 when neither answers.
#[must_use]
pub fn machine_memory_mb() -> u32 {
    let bytes = if cfg!(target_os = "macos") {
        mac_memory_bytes()
    } else {
        std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
            m.lines()
                .find_map(|l| l.strip_prefix("MemTotal:"))
                .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
                .map(|kib| kib << 10)
        })
    };
    u32::try_from(bytes.unwrap_or(0) >> 20).unwrap_or(u32::MAX)
}

/// Every core of the Mac: the most a person may set (the helper clamps it to what Virtualization.framework allows).
/// What the engine chooses by itself is [`auto_cpus`] of this.
#[must_use]
pub fn mac_cpus() -> u32 {
    std::thread::available_parallelism().map_or(4, |n| u32::try_from(n.get()).unwrap_or(4))
}

#[cfg(test)]
mod tests {
    use super::{BOOT_MB, auto_cpus, ceiling_mb};

    #[test]
    fn the_engines_own_cpu_count_is_four_fifths_of_the_cores_and_never_none() {
        for (machine, auto) in [(18, 14), (8, 6), (4, 3), (2, 1), (1, 1), (10, 8), (0, 1)] {
            assert_eq!(auto_cpus(machine), auto, "{machine} cores");
        }
        assert_eq!(auto_cpus(u32::MAX), 3_435_973_836, "no overflow");
    }

    #[test]
    fn the_ceiling_leaves_macos_a_quarter_and_never_less_than_4_gib() {
        const GIB: u64 = 1 << 30;
        assert_eq!(ceiling_mb(36 * GIB), 27 * 1024, "this Mac");
        assert_eq!(ceiling_mb(16 * GIB), 12 * 1024);
        assert_eq!(ceiling_mb(8 * GIB), 4 * 1024, "4 GiB kept, not 2");
        assert_eq!(ceiling_mb(128 * GIB), 96 * 1024);
        assert_eq!(
            ceiling_mb(4 * GIB),
            BOOT_MB,
            "never under what the kernel starts with"
        );
        assert_eq!(ceiling_mb(0), BOOT_MB);
        // Whole blocks of 128 MiB.
        assert_eq!(ceiling_mb(17 * GIB + (300 << 20)) % 128, 0);
    }
}
