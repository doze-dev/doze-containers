//! Disk on demand: when the data disk's file system nears full and its device is larger, the agent grows the file
//! system while it is mounted (decision 0021); when it nears full and cannot grow, the engine is told so before it is
//! full. Everything about how much and when is decided here, pure; `linux/diskwatch.rs` looks and acts, at the
//! times [`crate::diskfull`] sets (no loop of its own).
//!
//! **The device.** The engine makes the disk's file larger than its file system before each boot (a sparse file: the
//! size costs the Mac nothing until written), as far as the Mac's free space allows. Virtualization.framework reads a
//! disk's size only when the VM starts, so a device that grows waits for the next wake; the file system grows within
//! it at any time, `EXT4_IOC_RESIZE_FS`, as `resize2fs` does online.
//!
//! **The marks.** It grows when under an eighth of the file system is free for containers (at least 512 MiB, at most
//! 8 GiB): by half again, at least 8 GiB, up to the device. It is **nearly full** under a thirty-second (at least
//! 256 MiB, at most 2 GiB) and no longer once twice that is free; under that the engine says so, and the agent has
//! grown it already if it could. On a small disk (the 96 MiB of the agent's own tests) the grow mark is at most a
//! quarter of it and the nearly-full mark an eighth: a disk that is mostly free is never nearly full.

/// Free bytes for containers under which the file system is grown, for one of `fs_bytes`.
#[must_use]
pub fn grow_under(fs_bytes: u64) -> u64 {
    (fs_bytes / 8).clamp(512 << 20, 8 << 30).min(fs_bytes / 4)
}

/// The size to grow a file system of `fs_bytes` to on a device of `device_bytes`, in whole blocks of `block`;
/// `None` when the device has no more than 64 MiB beyond it.
#[must_use]
pub fn grown(fs_bytes: u64, device_bytes: u64, block: u64) -> Option<u64> {
    if block == 0 || device_bytes <= fs_bytes.saturating_add(64 << 20) {
        return None;
    }
    let want = fs_bytes.saturating_add((fs_bytes / 2).max(8 << 30));
    let to = want.min(device_bytes) / block * block;
    (to > fs_bytes).then_some(to)
}

/// Free bytes for containers under which the disk is nearly full (and the engine says so), for one of `fs_bytes`.
#[must_use]
pub fn low_under(fs_bytes: u64) -> u64 {
    (fs_bytes / 32).clamp(256 << 20, 2 << 30).min(fs_bytes / 8)
}

/// Whether the disk is nearly full, as the engine was last told: under [`low_under`], until twice that is free.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Low {
    low: bool,
}

impl Low {
    /// Takes a reading. `Some` is a change the engine is to be told.
    pub fn read(&mut self, fs_bytes: u64, free_bytes: u64) -> Option<bool> {
        let mark = low_under(fs_bytes);
        let now = if self.low {
            free_bytes < mark.saturating_mul(2)
        } else {
            free_bytes < mark
        };
        (now != std::mem::replace(&mut self.low, now)).then_some(now)
    }

    /// The mark the next change is at, for the disk watch's next look.
    #[must_use]
    pub fn mark(self, fs_bytes: u64) -> u64 {
        if self.low { 0 } else { low_under(fs_bytes) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    #[test]
    fn the_marks_fit_the_disk() {
        assert_eq!(grow_under(64 * GIB), 8 * GIB);
        assert_eq!(grow_under(2 * GIB), 512 * MIB);
        assert_eq!(grow_under(16 * GIB), 2 * GIB);
        assert_eq!(low_under(64 * GIB), 2 * GIB);
        assert_eq!(low_under(2 * GIB), 256 * MIB);
        assert!(
            low_under(64 * GIB) < grow_under(64 * GIB),
            "it grows before it is said to be low"
        );
        // The agent's tests' 96 MiB disk (about 87 MiB of file system): mostly free is not nearly full, and both
        // marks stay over the full mark.
        let small = 87 * MIB;
        assert_eq!(low_under(small), small / 8);
        assert_eq!(grow_under(small), small / 4);
        assert!(low_under(small) > crate::diskfull::marks(small).0);
    }

    #[test]
    fn it_grows_by_half_again_up_to_the_device() {
        assert_eq!(grown(64 * GIB, 900 * GIB, 4096), Some(96 * GIB));
        assert_eq!(
            grown(2 * GIB, 900 * GIB, 4096),
            Some(10 * GIB),
            "at least 8 GiB"
        );
        assert_eq!(
            grown(64 * GIB, 70 * GIB, 4096),
            Some(70 * GIB),
            "up to the device"
        );
        assert_eq!(
            grown(64 * GIB, 64 * GIB + 64 * MIB, 4096),
            None,
            "no room worth it"
        );
        assert_eq!(grown(64 * GIB, 32 * GIB, 4096), None);
        assert_eq!(
            grown(64 * GIB, 70 * GIB + 1000, 4096),
            Some(70 * GIB),
            "whole blocks"
        );
        assert_eq!(grown(64 * GIB, 900 * GIB, 0), None);
    }

    #[test]
    fn nearly_full_is_said_once_and_over_only_past_twice_the_mark() {
        let mut low = Low::default();
        let fs = 64 * GIB;
        assert_eq!(low.read(fs, 10 * GIB), None);
        assert_eq!(low.read(fs, 2 * GIB - 1), Some(true));
        assert_eq!(low.mark(fs), 0);
        assert_eq!(low.read(fs, 3 * GIB), None, "between the marks");
        assert_eq!(low.read(fs, 4 * GIB), Some(false));
        assert_eq!(low.mark(fs), 2 * GIB);
    }
}
