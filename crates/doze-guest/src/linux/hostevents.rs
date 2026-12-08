//! File events for changes made on the host: the paths the engine reports go to the kernel's
//! `/dev/doze-fsnotify` (`assets/kernel/doze-fsnotify.patch`), which looks each name on a path up again from the
//! share's top and raises the event a change made in the guest would have raised: a create, a delete, a move, a
//! modify. Nothing is written to the host's files, and the kernel raises a create, delete or move only for a name
//! whose state it finds changed.
//!
//! The agent does not open the path itself: opening it would make the guest learn of a new name before the
//! kernel compares, and the create would never be told. The kernel walks the path through its own entries,
//! following no link and no `..`, from the share's directory, which it resolves following no link either.
//!
//! A write is one batch, `<share's directory>\0<path beneath it>\0` for each path. A move is told as one only when
//! both of its names are in the same batch, so a request's paths go in as few batches as the kernel takes. A read
//! after the write says what the batch did.

use std::collections::BTreeSet;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use doze_containers_proto::guest::Raised;
use rustix::fs::{Mode, OFlags};

/// The kernel's device.
const DEVICE: &str = "/dev/doze-fsnotify";
/// The most bytes, and the most names on all paths together, the kernel takes in one write.
const MOST_BYTES: usize = 1024 * 1024;
const MOST_NAMES: usize = 32_768;

/// The device, opened at the first request.
#[derive(Default)]
pub(crate) struct Events {
    device: Option<OwnedFd>,
    said_missing: bool,
}

impl Events {
    /// Raises the events for `paths`, each a share's directory (relative to `shares`) and a path beneath it.
    pub(crate) fn raise(&mut self, shares: &Path, paths: &[Option<(String, String)>]) -> Raised {
        let mut raised = Raised::default();
        let mut records = BTreeSet::new();
        for path in paths {
            let found = path.as_ref().and_then(|(share, relative)| {
                let relative = relative.trim_matches('/');
                let root = shares.join(share);
                (!relative.is_empty()).then_some((root.to_str()?.to_owned(), relative.to_owned()))
            });
            match found {
                Some(record) => {
                    records.insert(record);
                }
                None => raised.skipped += 1,
            }
        }
        let Some(device) = self.device() else {
            raised.skipped += u32::try_from(records.len()).unwrap_or(u32::MAX);
            return raised;
        };
        for batch in batches(&records) {
            let told = rustix::io::write(device.as_fd(), &batch)
                .ok()
                .filter(|n| *n == batch.len())
                .and_then(|_| counts(device.as_fd()));
            match told {
                Some((present, gone, skipped)) => {
                    raised.files += present;
                    raised.directories += gone;
                    raised.skipped += skipped;
                }
                None => raised.skipped += records_in(&batch),
            }
        }
        raised
    }

    fn device(&mut self) -> Option<&OwnedFd> {
        if self.device.is_none() {
            let flags = OFlags::RDWR | OFlags::CLOEXEC;
            match rustix::fs::open(DEVICE, flags, Mode::empty()) {
                Ok(fd) => self.device = Some(fd),
                Err(e) if !self.said_missing => {
                    self.said_missing = true;
                    crate::linux::log(&format!("file events: {DEVICE}: {e}; none are raised"));
                }
                Err(_) => {}
            }
        }
        self.device.as_ref()
    }
}

/// What the last write did: names told as there, names told as gone, and paths that raised nothing.
fn counts(device: BorrowedFd<'_>) -> Option<(u32, u32, u32)> {
    let mut out = [0_u8; 12];
    let read = rustix::io::read(device, &mut out).ok()?;
    let word = |at: usize| {
        out.get(at..at + 4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(u32::from_le_bytes)
    };
    (read == out.len()).then_some(())?;
    Some((word(0)?, word(4)?, word(8)?))
}

/// The records as the kernel's writes: in path order, so that a new folder is told before what is in it.
fn batches(records: &BTreeSet<(String, String)>) -> Vec<Vec<u8>> {
    let mut sorted: Vec<&(String, String)> = records.iter().collect();
    sorted.sort_by_cached_key(|(root, relative)| format!("{root}/{relative}"));
    let mut all = Vec::new();
    let mut batch = Vec::new();
    let mut names = 0;
    for (root, relative) in sorted {
        let size = root.len() + relative.len() + 2;
        let more = relative.split('/').count();
        if !batch.is_empty() && (names + more > MOST_NAMES || batch.len() + size > MOST_BYTES) {
            all.push(std::mem::take(&mut batch));
            names = 0;
        }
        batch.extend_from_slice(root.as_bytes());
        batch.push(0);
        batch.extend_from_slice(relative.as_bytes());
        batch.push(0);
        names += more;
    }
    if !batch.is_empty() {
        all.push(batch);
    }
    all
}

fn records_in(batch: &[u8]) -> u32 {
    u32::try_from(batch.iter().filter(|b| **b == 0).count() / 2).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(records: &[(&str, &str)]) -> BTreeSet<(String, String)> {
        records
            .iter()
            .map(|(d, l)| ((*d).to_owned(), (*l).to_owned()))
            .collect()
    }

    #[test]
    fn a_batch_is_each_share_and_path_with_a_nul_after_each_in_path_order() {
        let records = set(&[("/s", "a/f"), ("/s", "a"), ("/s", "a b")]);
        let all = batches(&records);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0], b"/s\0a\0/s\0a b\0/s\0a/f\0".to_vec());
        assert_eq!(records_in(&all[0]), 3);
    }

    #[test]
    fn batches_are_cut_at_the_kernels_limits() {
        let many: BTreeSet<(String, String)> = (0..MOST_NAMES / 2 + 3)
            .map(|i| ("/s".to_owned(), format!("d/{i:05}")))
            .collect();
        let all = batches(&many);
        assert_eq!(all.len(), 2);
        assert_eq!(records_in(&all[0]), u32::try_from(MOST_NAMES / 2).unwrap());
        assert_eq!(records_in(&all[1]), 3);
        let long = "d".repeat(4000);
        let big: BTreeSet<(String, String)> = (0..300)
            .map(|i| (format!("/{long}"), format!("{i}")))
            .collect();
        assert!(batches(&big).iter().all(|b| b.len() <= MOST_BYTES));
    }

    #[test]
    fn the_share_itself_and_a_path_in_no_share_are_skipped() {
        let mut events = Events {
            device: None,
            said_missing: true,
        };
        let paths = [
            Some(("tag/s".to_owned(), "/".to_owned())),
            None,
            Some(("tag/s".to_owned(), "a.txt".to_owned())),
        ];
        // No device here: the one path that would be written is skipped as well.
        let raised = events.raise(Path::new("/nonexistent-shares"), &paths);
        assert_eq!(raised.skipped, 3);
        assert_eq!(raised.files + raised.directories, 0);
    }
}
