//! `disk-full` and `disk-nearly-full`: the containers' data disk, from the agent's `disk` events.
//!
//! The agent grows the disk's file system while it is mounted when its device has room, and says the level when it
//! crosses a mark: full (`full: true`), nearly full or room again (`full: false` with the level). Nearly full is read
//! here against the agent's own mark ([`low_under`], the same as `doze_guest::diskgrow::low_under`); the agent has
//! grown the disk first if it could, so a nearly full disk is one that cannot grow until the next wake (its device
//! is set before each boot from the Mac's free space, `crate::disksize`). Both notices are about the engine (subject
//! empty); one taken back when the other is raised, both when there is room.

use std::collections::BTreeMap;

use doze_containers_proto::ErrorCode;
use doze_fs::fs::Fs;

use super::super::{Engine, Inner, fault};
use super::oom::size;

/// The containers' disk is full.
pub const DISK_FULL: &str = "disk-full";
/// The containers' disk is nearly full and cannot grow now.
pub const DISK_NEARLY_FULL: &str = "disk-nearly-full";

/// Free bytes under which a file system of `fs_bytes` is nearly full: the agent's mark.
#[must_use]
pub fn low_under(fs_bytes: u64) -> u64 {
    (fs_bytes / 32).clamp(256 << 20, 2 << 30).min(fs_bytes / 8)
}

/// The Mac's free space where the engine keeps its data, if it can be asked.
fn mac_free(data: &std::path::Path) -> Option<u64> {
    let volume = rustix::fs::statvfs(data).ok()?;
    Some(volume.f_bavail.saturating_mul(volume.f_frsize))
}

const HINT: &str = "remove images and stopped containers you no longer need (docker system prune) and volumes \
                    by name (docker volume rm), or free space on the Mac: the disk grows into it at the next wake";
/// With `--disk-max-gib` set, the disk grows no further than that.
const HINT_CAPPED: &str = "remove images and stopped containers you no longer need (docker system prune) and \
                           volumes by name (docker volume rm), or raise the engine's --disk-max-gib";
/// On a Linux host the containers' data is a directory of the host's own disk.
const HINT_HOSTED: &str = "remove images and stopped containers you no longer need (docker system prune) and \
                           volumes by name (docker volume rm), or free space on this machine";

impl<F: Fs> Engine<F> {
    /// The agent's `disk` event.
    pub(crate) fn disk_level(
        &self,
        inner: &mut Inner<F>,
        full: bool,
        disk_bytes: u64,
        free_bytes: u64,
    ) {
        let kind = if full {
            DISK_FULL
        } else if free_bytes < low_under(disk_bytes) {
            DISK_NEARLY_FULL
        } else {
            self.need_over(inner, DISK_FULL, "");
            self.need_over(inner, DISK_NEARLY_FULL, "");
            return;
        };
        let other = if full { DISK_NEARLY_FULL } else { DISK_FULL };
        self.need_over(inner, other, "");
        let message = if full {
            format!(
                "The containers' disk is full: {} free of {}",
                size(free_bytes),
                size(disk_bytes)
            )
        } else if self.config.hosted {
            format!(
                "The containers' disk is nearly full: {} free of {}",
                size(free_bytes),
                size(disk_bytes)
            )
        } else {
            format!(
                "The containers' disk is nearly full: {} free of {}, and it cannot grow until the engine wakes again",
                size(free_bytes),
                size(disk_bytes)
            )
        };
        let mut why = fault(ErrorCode::Host, message);
        why.hint = Some(match self.config.disk_max_bytes {
            _ if self.config.hosted => HINT_HOSTED.to_owned(),
            Some(max) => format!("{HINT_CAPPED} (now {})", size(max)),
            None => HINT.to_owned(),
        });
        let mut facts: BTreeMap<String, String> = [
            ("disk_bytes", disk_bytes.to_string()),
            ("free_bytes", free_bytes.to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        if let Some(mac) = mac_free(&self.config.data) {
            facts.insert("mac_free_bytes".into(), mac.to_string());
        }
        self.need(inner, (kind, ""), why, facts);
    }
}
