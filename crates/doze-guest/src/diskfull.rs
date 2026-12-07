//! When the data disk is full: the marks the `disk` event is sent at, and how often the agent looks.
//!
//! The kernel has no notice for "this file system is full", so the agent asks (`statvfs`, which reads a few
//! counters and touches no disk). Everything about when is decided here, pure, so it is tested on any system.
//!
//! **The marks.** What counts is what is free *for containers* (ext4 keeps a reserve back that only the agent
//! can use). The disk is **full** when that falls under 16 MiB: one segment of postgres's write-ahead log, the
//! smallest step in which the most common thing kept on this disk grows, so under it the next step fails. It
//! has **room again** at four times that, 64 MiB. The gap is the hysteresis: a container that writes until it
//! is refused, frees a little and writes again moves the level around the lower mark for ever, and that is
//! one event, not one per look; room again means somebody deleted something that matters. On a small disk the
//! marks are a sixteenth and a quarter of its size, so that both can be reached.
//!
//! **How often.** A level changes no faster than the disk can be written, so the agent sleeps for the time
//! the fastest writer would need to bring the level to the mark it is waiting for (4 GiB a second: more than
//! a virtio disk on any Mac's storage takes), no less than a quarter of a second and no more than thirty.
//! With 60 GiB free that is one `statvfs` every fifteen seconds. Once full it looks every second:
//! a deletion frees any amount at once, and a second is soon enough to say so.

use std::time::Duration;

/// Under this many bytes free for containers the disk is full (on a disk of at least 256 MiB).
pub const FULL_UNDER: u64 = 16 << 20;

/// With this many bytes free for containers a full disk has room again (on a disk of at least 256 MiB).
pub const ROOM_FROM: u64 = 64 << 20;

/// The fastest the level is taken to move, in bytes a second.
const FASTEST: u64 = 4 << 30;

/// The two marks for a disk of this size: full under the first, room again from the second.
#[must_use]
pub fn marks(disk_bytes: u64) -> (u64, u64) {
    (
        FULL_UNDER.min(disk_bytes / 16),
        ROOM_FROM.min(disk_bytes / 4),
    )
}

/// Whether the disk is full, as the engine was last told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gauge {
    full: bool,
}

impl Gauge {
    /// Takes a reading. `Some` is a change the engine is to be told: `true` for full, `false` for room again.
    pub fn read(&mut self, disk_bytes: u64, free_bytes: u64) -> Option<bool> {
        let (full_under, room_from) = marks(disk_bytes);
        let now = if self.full {
            free_bytes < room_from
        } else {
            free_bytes < full_under
        };
        (now != std::mem::replace(&mut self.full, now)).then_some(now)
    }

    /// Whether the last reading left the disk full.
    #[must_use]
    pub fn is_full(self) -> bool {
        self.full
    }

    /// How long until the next reading, after one that found `free_bytes`.
    #[must_use]
    pub fn next_look(self, disk_bytes: u64, free_bytes: u64) -> Duration {
        self.next_look_above(disk_bytes, free_bytes, &[])
    }

    /// The same, for the first the level could reach going down of `also` (the marks where the disk is grown and
    /// said to be nearly full, `crate::diskgrow`) and the full mark. A mark the level is under already is not
    /// waited for.
    #[must_use]
    pub fn next_look_above(self, disk_bytes: u64, free_bytes: u64, also: &[u64]) -> Duration {
        if self.full {
            return Duration::from_secs(1);
        }
        let mark = also
            .iter()
            .copied()
            .chain([marks(disk_bytes).0])
            .filter(|m| *m <= free_bytes)
            .max()
            .unwrap_or(0);
        let away = free_bytes.saturating_sub(mark);
        let millis = away.saturating_mul(1000) / FASTEST;
        Duration::from_millis(millis.clamp(250, 30_000))
    }
}

/// What a `start` may need on the container's writable layer for its mount points and working directory, at
/// the most: under this much free, the agent makes them itself out of the reserve before the child looks.
///
/// Measured: an ext4 directory is one 4 KiB block, an empty file none, and overlayfs makes one directory for
/// every directory of the image it has to write in. A start of an image without `/etc/resolv.conf` takes one
/// block (`/etc`); a volume at a new path three levels down takes three. A megabyte is 256 of them.
pub const A_START_NEEDS: u64 = 1 << 20;

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    #[test]
    fn the_marks_fit_the_disk() {
        assert_eq!(marks(64 * GIB), (16 * MIB, 64 * MIB));
        assert_eq!(marks(256 * MIB), (16 * MIB, 64 * MIB));
        // The 96 MiB disk of the tests, whose file system is about 87 MiB.
        let (full, room) = marks(87 * MIB);
        assert!(full > 5 * MIB && full < 6 * MIB && room > 21 * MIB && room < 22 * MIB);
        assert_eq!(marks(0), (0, 0));
    }

    #[test]
    fn full_is_said_once_and_room_again_only_past_the_higher_mark() {
        let mut gauge = Gauge::default();
        let disk = 64 * GIB;
        assert_eq!(gauge.read(disk, 40 * GIB), None);
        assert_eq!(
            gauge.read(disk, 16 * MIB),
            None,
            "at the mark is not under it"
        );
        assert_eq!(gauge.read(disk, 16 * MIB - 1), Some(true));
        // A writer at the edge: refused, frees a little, writes again.
        for free in [0, 4096, 20 * MIB, 0, 63 * MIB, 64 * MIB - 1, 0] {
            assert_eq!(gauge.read(disk, free), None, "{free}");
            assert!(gauge.is_full());
        }
        assert_eq!(gauge.read(disk, 64 * MIB), Some(false));
        // And down again between the marks: not full until under the lower one.
        assert_eq!(gauge.read(disk, 17 * MIB), None);
        assert!(!gauge.is_full());
        assert_eq!(gauge.read(disk, 0), Some(true));
        assert_eq!(gauge.read(disk, disk), Some(false));
    }

    #[test]
    fn a_disk_that_is_full_at_the_first_reading_is_said_to_be() {
        let mut gauge = Gauge::default();
        assert_eq!(gauge.read(64 * GIB, 0), Some(true));
        let mut empty = Gauge::default();
        assert_eq!(empty.read(64 * GIB, 60 * GIB), None, "room is not news");
    }

    #[test]
    fn it_looks_as_often_as_the_level_could_have_moved() {
        let gauge = Gauge::default();
        let disk = 64 * GIB;
        assert_eq!(gauge.next_look(1 << 40, 500 * GIB), Duration::from_secs(30));
        assert_eq!(gauge.next_look(disk, 60 * GIB).as_secs(), 14);
        // 4 GiB over the mark is one second of the fastest writer.
        assert_eq!(
            gauge.next_look(disk, 4 * GIB + 16 * MIB),
            Duration::from_secs(1)
        );
        assert_eq!(gauge.next_look(disk, 100 * MIB), Duration::from_millis(250));
        assert_eq!(gauge.next_look(disk, 0), Duration::from_millis(250));
        let mut full = Gauge::default();
        full.read(disk, 0);
        assert_eq!(full.next_look(disk, 0), Duration::from_secs(1));
        assert_eq!(full.next_look(disk, 63 * MIB), Duration::from_secs(1));
    }

    #[test]
    fn it_looks_for_the_nearest_mark_above_full_and_not_for_one_already_passed() {
        let gauge = Gauge::default();
        let disk = 64 * GIB;
        // 8 GiB over the grow mark: two seconds of the fastest writer, not fourteen.
        assert_eq!(
            gauge
                .next_look_above(disk, 16 * GIB, &[8 * GIB, 2 * GIB])
                .as_secs(),
            2
        );
        // Under the grow mark already (a disk that cannot grow): the nearly-full mark is next.
        assert_eq!(
            gauge
                .next_look_above(disk, 6 * GIB, &[8 * GIB, 2 * GIB])
                .as_secs(),
            1
        );
        assert_eq!(
            gauge.next_look_above(disk, 60 * GIB, &[]),
            gauge.next_look(disk, 60 * GIB)
        );
    }

    proptest::proptest! {
        #[test]
        fn events_alternate_whatever_the_readings(disk in 0u64..(1 << 40), frees in proptest::collection::vec(0u64..(1 << 40), 0..60)) {
            let mut gauge = Gauge::default();
            let mut last = false;
            for free in frees {
                let free = free.min(disk);
                if let Some(now) = gauge.read(disk, free) {
                    proptest::prop_assert_ne!(now, last, "two of the same event in a row");
                    let (full_under, room_from) = marks(disk);
                    let past = if now { free < full_under } else { free >= room_from };
                    proptest::prop_assert!(past);
                    last = now;
                }
                proptest::prop_assert_eq!(gauge.is_full(), last);
                proptest::prop_assert!(gauge.next_look(disk, free) >= Duration::from_millis(250));
            }
        }
    }
}
