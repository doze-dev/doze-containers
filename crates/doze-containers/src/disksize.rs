//! The data disk's device size, set before each boot (decision 0021): the file is sparse, so its size is a ceiling and
//! not a cost; the agent grows the file system inside it while the VM runs (`doze-guest`'s `diskgrow`). The device
//! stays ahead of what is used (twice the bytes the file holds on the Mac, at least 128 GiB) and within what the Mac
//! can hold (what the file holds plus the Mac's free space, less what is kept for the Mac). It never shrinks:
//! Virtualization.framework reads the size only at boot, and the file system inside is never made smaller.

use std::path::Path;

const GIB: u64 = 1 << 30;

/// The least device size a boot asks for.
const AT_LEAST: u64 = 128 * GIB;

/// What is kept free on the Mac's volume: a twentieth of it, at least 16 GiB.
#[must_use]
pub fn mac_keeps(volume_bytes: u64) -> u64 {
    (volume_bytes / 20).max(16 * GIB)
}

/// The size the data disk's file is to have before a boot, in whole GiB: `len` its size now, `held` what it holds on
/// the Mac, `free` and `volume` the Mac's volume's free space and size. Never less than `len`.
#[must_use]
pub fn device_bytes(len: u64, held: u64, free: u64, volume: u64) -> u64 {
    let ahead = held.saturating_mul(2).max(AT_LEAST);
    let room = held.saturating_add(free.saturating_sub(mac_keeps(volume)));
    (ahead.min(room) / GIB * GIB).max(len)
}

/// Makes the data disk's file at `disk` the size [`device_bytes`] says, at most `max` (`--disk-max-gib`), if that
/// is larger than it is. Gives the old and new sizes when it changed. Nothing is written: a sparse file's size is a
/// number in its inode.
///
/// # Errors
/// The disk or its volume cannot be asked, or the file cannot be made larger.
pub fn grow_file(disk: &Path, max: Option<u64>) -> std::io::Result<Option<(u64, u64)>> {
    use std::os::unix::fs::MetadataExt as _;
    let file = std::fs::OpenOptions::new().write(true).open(disk)?;
    let meta = file.metadata()?;
    let volume = rustix::fs::fstatvfs(&file)?;
    let (free, size) = (
        volume.f_bavail.saturating_mul(volume.f_frsize),
        volume.f_blocks.saturating_mul(volume.f_frsize),
    );
    let to = device_bytes(meta.len(), meta.blocks().saturating_mul(512), free, size)
        .min(max.unwrap_or(u64::MAX));
    if to <= meta.len() {
        return Ok(None);
    }
    file.set_len(to)?;
    Ok(Some((meta.len(), to)))
}

#[cfg(test)]
mod tests {
    use super::{GIB, device_bytes, mac_keeps};

    #[test]
    fn the_device_keeps_ahead_of_use_within_what_the_mac_can_hold() {
        let volume = 1800 * GIB;
        assert_eq!(mac_keeps(volume), 90 * GIB);
        assert_eq!(mac_keeps(250 * GIB), 16 * GIB);
        // A fresh 64 GiB disk holding 1 GiB on a Mac with 900 GiB free: 128 GiB.
        assert_eq!(device_bytes(64 * GIB, GIB, 900 * GIB, volume), 128 * GIB);
        // 200 GiB held: twice that.
        assert_eq!(
            device_bytes(128 * GIB, 200 * GIB, 900 * GIB, volume),
            400 * GIB
        );
        // A Mac with 40 GiB free and 16 kept: what is held plus 24 GiB.
        assert_eq!(
            device_bytes(64 * GIB, 30 * GIB, 40 * GIB, 250 * GIB),
            64 * GIB,
            "never smaller"
        );
        assert_eq!(
            device_bytes(64 * GIB, 50 * GIB, 40 * GIB, 250 * GIB),
            74 * GIB
        );
        // A Mac with less free than it keeps: the size it has.
        assert_eq!(
            device_bytes(64 * GIB, 10 * GIB, 10 * GIB, 250 * GIB),
            64 * GIB
        );
        // Whole GiB.
        assert_eq!(device_bytes(0, GIB + 7, 900 * GIB, volume) % GIB, 0);
    }
}
