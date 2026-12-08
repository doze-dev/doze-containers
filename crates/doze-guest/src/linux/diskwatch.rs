//! The `disk` event: the data disk became full, nearly full, or has room again; and the data disk grown while it
//! is mounted when its device has room (decision 0021, [`crate::diskgrow`]).
//!
//! One thread asks the file system how much is free (`statvfs`: counters, no disk access) and says so when the
//! answer crosses a mark. The marks, their hysteresis and how long it sleeps between two looks are
//! [`crate::diskfull`]'s. The event is kept for an engine that is not connected, like an exit: a disk that
//! filled while nobody was there is still full when somebody comes.

use std::os::fd::AsFd as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doze_containers_proto::Fault;
use doze_containers_proto::guest::{Event, Frame};

use crate::diskfull::Gauge;
use crate::diskgrow::{self, Low};
use crate::linux::channel::Channel;

/// What is free for containers on the file system at `data`, and its size, in bytes.
pub(crate) fn level(data: &std::path::Path) -> Option<(u64, u64)> {
    let stat = rustix::fs::statvfs(data).ok()?;
    Some((
        stat.f_blocks.saturating_mul(stat.f_frsize),
        stat.f_bavail.saturating_mul(stat.f_frsize),
    ))
}

/// Starts the watcher for the data disk mounted (or standing) at `data`, if there is one.
pub(crate) fn start(data: &Result<Option<PathBuf>, Fault>, channel: &Arc<Channel>) {
    let Ok(Some(data)) = data else {
        return;
    };
    let (data, channel) = (data.clone(), channel.clone());
    std::thread::spawn(move || {
        let (mut gauge, mut low) = (Gauge::default(), Low::default());
        // Whether growing is worth trying: a VM's disk whose device is larger than its file system. Asked again
        // only after a grow.
        let mut room = crate::linux::datadisk::sizes();
        loop {
            // A disk that cannot be asked (it is gone at shutdown) ends the watch.
            let Some((disk_bytes, disk_free_bytes)) = level(&data) else {
                return;
            };
            let can_grow = room.is_some_and(|(device, block, fs)| {
                diskgrow::grown(fs, device, u64::from(block)).is_some()
            });
            if can_grow && disk_free_bytes < diskgrow::grow_under(disk_bytes) {
                // A refused grow is not tried again in this boot: the watch would spin on it.
                room = grow(&data, room)
                    .then(crate::linux::datadisk::sizes)
                    .flatten();
                continue;
            }
            let full_said = gauge.read(disk_bytes, disk_free_bytes);
            if let Some(full) = full_said {
                crate::linux::log(&format!(
                    "the data disk {}: {} MiB free for containers",
                    if full { "is full" } else { "has room again" },
                    disk_free_bytes >> 20
                ));
                tell(&channel, full, disk_bytes, disk_free_bytes);
            }
            // Nearly full: said with `full: false` and the level, which the engine reads against the same mark.
            // Read every look, but said only when the full event said nothing: room again after full carries the
            // level already, and a second event with the same numbers would be one too many.
            let low_said = low.read(disk_bytes, disk_free_bytes);
            if let Some(now) = low_said
                && full_said.is_none()
                && !gauge.is_full()
            {
                crate::linux::log(&format!(
                    "the data disk {}: {} MiB free for containers",
                    if now { "is nearly full" } else { "has room" },
                    disk_free_bytes >> 20
                ));
                tell(&channel, false, disk_bytes, disk_free_bytes);
            }
            let grow_mark = if can_grow {
                diskgrow::grow_under(disk_bytes)
            } else {
                0
            };
            let also = [grow_mark, low.mark(disk_bytes)];
            std::thread::sleep(gauge.next_look_above(disk_bytes, disk_free_bytes, &also));
        }
    });
}

fn tell(channel: &Channel, full: bool, disk_bytes: u64, disk_free_bytes: u64) {
    channel.event(&Frame::Event(Event::Disk {
        full,
        disk_bytes,
        disk_free_bytes,
    }));
}

/// Grows the file system at `data` within its device, by [`diskgrow::grown`]. Whether it did.
fn grow(data: &Path, room: Option<(u64, u32, u64)>) -> bool {
    let Some((device, block, fs)) = room else {
        return false;
    };
    let Some(to) = diskgrow::grown(fs, device, u64::from(block)) else {
        return false;
    };
    let result = std::fs::File::open(data)
        .and_then(|dir| crate::sys::ext4_resize(dir.as_fd(), to / u64::from(block)));
    match result {
        Ok(()) => {
            crate::linux::log(&format!(
                "the data disk grew from {} to {} MiB (its device {} MiB)",
                fs >> 20,
                to >> 20,
                device >> 20
            ));
            true
        }
        Err(e) => {
            crate::linux::log(&format!(
                "the data disk could not grow to {} MiB: {e}",
                to >> 20
            ));
            false
        }
    }
}
