//! `docker diff`: the list of what a container changed, put together as Docker's engine puts it together.
//!
//! The walk of the writable layer is in `linux::archive::changes`; this is the part with no file in it. A
//! path that was added, deleted or modified makes every directory above it that is in the image "modified"
//! (the root itself is never listed), and the list comes out sorted by path. That is what the engine on this
//! machine reports (Docker 29 with the containerd image store; `tests/cp-golden/recorded/diff.txt`).

use std::collections::BTreeMap;

use doze_containers_proto::guest::{Change, ChangeKind};

/// What Docker lays over every image before a container sees it (its "init layer"): the places it mounts
/// over. They are in no image and Docker's diff never lists them, because it compares the container with
/// the image AND that layer. The agent makes the same mount points in the writable layer, so its diff
/// passes over them when they are what a mount point is: an empty file, a directory, or `mtab`'s link.
pub const INIT_LAYER: [&str; 11] = [
    "/.dockerenv",
    "/dev",
    "/dev/console",
    "/dev/pts",
    "/dev/shm",
    "/etc/hostname",
    "/etc/hosts",
    "/etc/mtab",
    "/etc/resolv.conf",
    "/proc",
    "/sys",
];

/// The changes found so far, by path.
#[derive(Debug, Default)]
pub struct ChangeSet {
    kinds: BTreeMap<String, ChangeKind>,
}

impl ChangeSet {
    /// Nothing changed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records what happened to the absolute path `path`, and with it that every directory above it changed,
    /// unless more is already known about that directory (it was added itself, say).
    pub fn record(&mut self, path: &str, kind: ChangeKind) {
        let mut above = path;
        while let Some((parent, _)) = above.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            self.kinds
                .entry(parent.to_owned())
                .or_insert(ChangeKind::Modified);
            above = parent;
        }
        self.kinds.insert(path.to_owned(), kind);
    }

    /// How many paths are listed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// Whether nothing is listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// The list, sorted by path.
    #[must_use]
    pub fn into_sorted(self) -> Vec<Change> {
        self.kinds
            .into_iter()
            .map(|(path, kind)| Change { path, kind })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(set: ChangeSet) -> Vec<String> {
        set.into_sorted()
            .into_iter()
            .map(|change| {
                let letter = match change.kind {
                    ChangeKind::Modified => 'C',
                    ChangeKind::Added => 'A',
                    ChangeKind::Deleted => 'D',
                };
                format!("{letter} {}", change.path)
            })
            .collect()
    }

    #[test]
    fn a_change_marks_the_directories_above_it_and_never_the_root() {
        let mut set = ChangeSet::new();
        assert!(set.is_empty());
        // In the order a walk finds them: a directory before what is in it.
        set.record("/work", ChangeKind::Added);
        set.record("/work/a", ChangeKind::Added);
        set.record("/work/a/one", ChangeKind::Added);
        set.record("/etc/motd", ChangeKind::Deleted);
        set.record("/etc/passwd", ChangeKind::Modified);
        set.record("/media/floppy", ChangeKind::Modified);
        set.record("/var/spool/cron", ChangeKind::Deleted);
        set.record("/top", ChangeKind::Added);
        assert_eq!(set.len(), 12);
        assert_eq!(
            shown(set),
            [
                "C /etc",
                "D /etc/motd",
                "C /etc/passwd",
                "C /media",
                "C /media/floppy",
                "A /top",
                "C /var",
                "C /var/spool",
                "D /var/spool/cron",
                "A /work",
                "A /work/a",
                "A /work/a/one",
            ]
        );
    }

    #[test]
    fn what_is_known_of_a_directory_is_not_lost_to_a_change_below_it() {
        let mut set = ChangeSet::new();
        set.record("/a/b", ChangeKind::Added);
        set.record("/a/b/c", ChangeKind::Added);
        set.record("/a/gone", ChangeKind::Deleted);
        assert_eq!(shown(set), ["C /a", "A /a/b", "A /a/b/c", "D /a/gone"]);
    }
}
