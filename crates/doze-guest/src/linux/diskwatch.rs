//! The `disk` event: the data disk became full, or has room again.
//!
//! One thread asks the file system how much is free (`statvfs`: counters, no disk access) and says so when the
//! answer crosses a mark. The marks, their hysteresis and how long it sleeps between two looks are
//! [`crate::diskfull`]'s. The event is kept for an engine that is not connected, like an exit: a disk that
//! filled while nobody was there is still full when somebody comes.

use std::path::PathBuf;
use std::sync::Arc;

use doze_containers_proto::Fault;
use doze_containers_proto::guest::{Event, Frame};

use crate::diskfull::Gauge;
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
        let mut gauge = Gauge::default();
        loop {
            // A disk that cannot be asked (it is gone at shutdown) ends the watch.
            let Some((disk_bytes, disk_free_bytes)) = level(&data) else {
                return;
            };
            if let Some(full) = gauge.read(disk_bytes, disk_free_bytes) {
                crate::linux::log(&format!(
                    "the data disk {}: {} MiB free for containers",
                    if full { "is full" } else { "has room again" },
                    disk_free_bytes >> 20
                ));
                channel.event(&Frame::Event(Event::Disk {
                    full,
                    disk_bytes,
                    disk_free_bytes,
                }));
            }
            std::thread::sleep(gauge.next_look(disk_bytes, disk_free_bytes));
        }
    });
}
