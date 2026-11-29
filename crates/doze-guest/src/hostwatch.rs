//! File changes on the host, for the engine's side of `file-events`: which of the changes a host watcher
//! reports are news.
//!
//! The guest's kernel is not told when a shared file changes on the host, so the engine watches the bound
//! directories (FSEvents on macOS) and passes each changed path to the agent, which raises a modify event on
//! it in the guest by setting its modification time to what it already is. That touch is itself a change of
//! the file as the host's watcher sees it, and it comes back as another report of the same path. [`Changes`]
//! is what stops the echo: a path is passed on only when what the host says of it (modification time, size,
//! inode) differs from what it said when the path was last passed on. The agent's touch changes none of the
//! three.

use std::collections::{HashMap, VecDeque};

/// What the host says of a path at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// Its modification time, in nanoseconds since the epoch.
    pub modified_ns: i128,
    /// Its size in bytes.
    pub size: u64,
    /// Its inode number: a file replaced by a rename has another.
    pub inode: u64,
}

/// What was last passed on for each path, for the most recent paths.
#[derive(Debug)]
pub struct Changes {
    last: HashMap<String, Option<Seen>>,
    order: VecDeque<String>,
    bound: usize,
}

impl Default for Changes {
    fn default() -> Self {
        Self::new(65_536)
    }
}

impl Changes {
    /// Remembers at most `bound` paths; a path forgotten is passed on once more than it needed to be.
    #[must_use]
    pub fn new(bound: usize) -> Self {
        Self {
            last: HashMap::new(),
            order: VecDeque::new(),
            bound: bound.max(1),
        }
    }

    /// Whether a report of `path` is news: `now` is what the host says of it at this moment (`None`: it is
    /// gone). True for a path not seen before, and for one whose state is not what it was when it was last
    /// passed on; the new state is then remembered.
    pub fn changed(&mut self, path: &str, now: Option<Seen>) -> bool {
        if self.last.get(path) == Some(&now) {
            return false;
        }
        if self.last.insert(path.to_owned(), now).is_none() {
            self.order.push_back(path.to_owned());
            while self.order.len() > self.bound {
                if let Some(oldest) = self.order.pop_front() {
                    self.last.remove(&oldest);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(modified_ns: i128, size: u64, inode: u64) -> Option<Seen> {
        Some(Seen {
            modified_ns,
            size,
            inode,
        })
    }

    #[test]
    fn an_echo_is_not_news_and_a_change_is() {
        let mut changes = Changes::default();
        assert!(changes.changed("/a/f", seen(10, 5, 1)));
        // The agent's touch: the same time, size and inode come back.
        assert!(!changes.changed("/a/f", seen(10, 5, 1)));
        assert!(!changes.changed("/a/f", seen(10, 5, 1)));
        // An edit in place, a save by rename with the same time and size, a removal, a return.
        assert!(changes.changed("/a/f", seen(11, 5, 1)));
        assert!(changes.changed("/a/f", seen(11, 5, 2)));
        assert!(changes.changed("/a/f", None));
        assert!(!changes.changed("/a/f", None));
        assert!(changes.changed("/a/f", seen(11, 5, 2)));
        // A path never seen is news even when it is already gone.
        assert!(changes.changed("/a/gone", None));
    }

    #[test]
    fn the_memory_is_bounded() {
        let mut changes = Changes::new(2);
        assert!(changes.changed("/1", seen(1, 1, 1)));
        assert!(changes.changed("/2", seen(1, 1, 2)));
        assert!(changes.changed("/3", seen(1, 1, 3)));
        // The oldest was forgotten, so it is news once more; the newest is not.
        assert!(!changes.changed("/3", seen(1, 1, 3)));
        assert!(changes.changed("/1", seen(1, 1, 1)));
        assert_eq!(changes.last.len(), 2);
        assert_eq!(changes.order.len(), 2);
    }
}
