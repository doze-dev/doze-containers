//! The data disk: one ext4 file system the host made, mounted read-write, where everything that must outlive a
//! container's process lives.
//!
//! ```text
//! <data>/containers/<id>/upper    a container's writable layer (and `work` beside it, for overlayfs):
//!                                 made at `prepare`, removed at `release`, kept across stop, start and an
//!                                 agent that restarts
//! <data>/volumes/...              volumes (see `volume`)
//! <data>/agent/                   the agent's own state; nothing yet
//! ```
//!
//! The agent finds the disk by its virtio serial number ([`SERIAL`]), reads its superblock ([`crate::ext4sb`])
//! and mounts it only if it is an ext4 file system with the features it knows. It never formats, and never writes
//! to a disk it does not recognise: such a disk is a refusal, by name, in the `not-ready` frame.
//!
//! Mount options, and why:
//!
//! - no `discard`: freed blocks are given back to the host by a trim of the whole file system two seconds
//!   after a container's process ends, a container or a volume is removed (once that settles), every ten
//!   minutes, and when the engine asks ([`crate::trims`], `linux/trim.rs`). `discard` sends a TRIM for every
//!   freed extent inside the journal commit an `fsync` waits for (a 1 GiB rewrite with fsync then waits for the
//!   holes the Mac punches), and measured no faster on any row of the head-to-head's files section.
//! - `noinit_itable`: the kernel does not zero the inode tables in the background. The image is a sparse file
//!   that reads as zeros where nothing was written, so they are zero already; zeroing them would write (and so
//!   allocate on the host) a gigabyte of zeros for a 64 GiB disk.
//! - `resuid` and `resgid` set to an id nobody has: the blocks the file system keeps in reserve are then for
//!   processes with `CAP_SYS_RESOURCE` only, which is the agent and not a container (not even its root). A
//!   container that fills the disk gets `ENOSPC`, and the agent can still make a directory.
//! - `nosuid`, `nodev` on the mount: the disk holds containers' files; none of them is a device or a set-id
//!   program as far as the agent's own view goes. (A container sees its files through its own overlay or bind
//!   mount, which has its own flags.)

use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use doze_containers_proto::{ErrorCode, Fault};
use rustix::mount::{MountFlags, mount};

use crate::ext4sb;
use crate::linux::log;
use crate::linux::volume::clear_leftovers;

/// The virtio serial number of the data disk.
pub(crate) const SERIAL: &str = "doze-data";

/// Where process 1 mounts it.
pub(crate) const MOUNT_POINT: &str = "/data";

/// An id no process has: the reserve is for `CAP_SYS_RESOURCE` alone.
pub(crate) const RESERVED_FOR: u32 = 65_533;

/// The data disk's device size and its file system's (block size and bytes, from the superblock as the kernel
/// keeps it), for growing it online (`diskwatch`). `None` with no disk, or one that cannot be read.
pub(crate) fn sizes() -> Option<(u64, u32, u64)> {
    let device = device()?;
    let name = device.file_name()?;
    let sectors: u64 = fs::read_to_string(Path::new("/sys/block").join(name).join("size"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let mut superblock = vec![0u8; ext4sb::LENGTH];
    let mut disk = File::open(&device).ok()?;
    disk.seek(SeekFrom::Start(ext4sb::OFFSET)).ok()?;
    disk.read_exact(&mut superblock).ok()?;
    let known = ext4sb::check(&superblock).ok()?;
    Some((sectors.saturating_mul(512), known.block_size, known.bytes))
}

fn device() -> Option<PathBuf> {
    for entry in fs::read_dir("/sys/block").ok()?.flatten() {
        let serial = fs::read_to_string(entry.path().join("serial")).unwrap_or_default();
        if serial.trim() == SERIAL {
            return Some(Path::new("/dev").join(entry.file_name()));
        }
    }
    None
}

fn refusal(message: String) -> Fault {
    let mut fault = Fault::new(ErrorCode::Host, message);
    fault.hint = Some(
        "the host makes the data disk's file system: ext4 with a journal, 4096-byte blocks and 256-byte inodes"
            .to_owned(),
    );
    fault
}

/// Finds, checks and mounts the data disk. `Ok(None)`: the host attached none, and the agent runs without
/// (writable layers in memory, no volumes).
///
/// # Errors
/// A disk that is there and is not a file system the agent knows, or that the kernel will not mount. Nothing
/// was written to it.
pub(crate) fn mount_disk() -> Result<Option<PathBuf>, Fault> {
    let Some(device) = device() else {
        return Ok(None);
    };
    let mut superblock = vec![0u8; ext4sb::LENGTH];
    let read = File::open(&device).and_then(|mut disk| {
        disk.seek(SeekFrom::Start(ext4sb::OFFSET))?;
        disk.read_exact(&mut superblock)
    });
    if let Err(e) = read {
        return Err(refusal(format!(
            "the data disk {} cannot be read: {e}",
            device.display()
        )));
    }
    let known = ext4sb::check(&superblock).map_err(refusal)?;
    // A guest that was never told the time is at 1970. The disk knows a time that has certainly passed.
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Realtime);
    if u64::try_from(now.tv_sec).unwrap_or(0) < known.written {
        let later = rustix::time::Timespec {
            tv_sec: i64::try_from(known.written).unwrap_or(0),
            tv_nsec: 0,
        };
        let _ = rustix::time::clock_settime(rustix::time::ClockId::Realtime, later);
    }
    let options = format!(
        "{}noinit_itable,resuid={RESERVED_FOR},resgid={RESERVED_FOR}",
        test_options()
    );
    let options = std::ffi::CString::new(options).map_err(|e| refusal(e.to_string()))?;
    mount(
        &device,
        MOUNT_POINT,
        "ext4",
        MountFlags::NOSUID | MountFlags::NODEV | test_flags(),
        Some(options.as_c_str()),
    )
    .map_err(|e| refusal(format!("the kernel will not mount the data disk: {e}")))?;
    let state = if known.needs_recovery {
        ", its journal replayed after an unclean stop"
    } else {
        ""
    };
    log(&format!(
        "data disk {}: ext4 {:?}, {} MiB{state}",
        device.display(),
        known.label,
        known.bytes >> 20
    ));
    open(Path::new(MOUNT_POINT)).map(Some)
}

/// Makes the layout under a data directory and clears what a crash left half-done.
///
/// # Errors
/// The directories cannot be made.
pub(crate) fn open(data: &Path) -> Result<PathBuf, Fault> {
    for part in ["containers", "volumes", "agent"] {
        let dir = data.join(part);
        fs::create_dir_all(&dir)
            .map_err(|e| refusal(format!("the data disk: making {}: {e}", dir.display())))?;
    }
    clear_leftovers(&data.join("containers"));
    Ok(data.to_path_buf())
}

/// Unmounts the data disk before the power goes, so that it is marked clean. The containers are gone by now;
/// if something still holds it, it is at least made read-only, which also settles the journal.
pub(crate) fn unmount() {
    if !Path::new(MOUNT_POINT).join("containers").exists() {
        return;
    }
    rustix::fs::sync();
    for _ in 0..200 {
        match rustix::mount::unmount(MOUNT_POINT, rustix::mount::UnmountFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::INVAL) => return,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    log("the data disk is still in use at shutdown; making it read-only");
    let _ = rustix::mount::mount_remount(MOUNT_POINT, MountFlags::RDONLY, "");
}

/// Mount options a measurement asks for on the kernel's command line (`doze.disk=discard,noatime`); nothing
/// in normal use. Only these two are taken.
fn test_options() -> String {
    let line = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let asked = line
        .split_whitespace()
        .find_map(|word| word.strip_prefix("doze.disk="))
        .unwrap_or_default();
    asked
        .split(',')
        .filter(|option| *option == "discard")
        .map(|option| format!("{option},"))
        .collect()
}

/// `noatime` asked for on the kernel's command line (`doze.disk=noatime`): a mount flag, not an option of ext4.
fn test_flags() -> MountFlags {
    let line = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let asked = line
        .split_whitespace()
        .find_map(|word| word.strip_prefix("doze.disk="))
        .unwrap_or_default();
    if asked.split(',').any(|option| option == "noatime") {
        MountFlags::NOATIME
    } else {
        MountFlags::empty()
    }
}
