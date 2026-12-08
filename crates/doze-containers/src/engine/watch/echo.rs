//! Changes the agent has been told of already, heard again from the host's watcher.
//!
//! A write made in the guest comes back from FSEvents, and a change both FSEvents and the poller see is reported
//! twice; telling the agent again would have the kernel raise a second modify event. (Until 2026-12-08 the agent
//! raised an event by setting the file's modification time to what it was, which came back as a change and once
//! told one edit to a watcher about ten times a second; it now writes nothing to the Mac's files.) A path is
//! told only when what the host says of it (modification time, size, inode) differs from what was last
//! told for it; a path that is gone is told once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the host says of a path: `None` when it is not there.
pub(crate) type Stamp = Option<(SystemTime, u64, u64)>;

/// The most paths remembered; past it the memory starts again (each path is then told once more at most).
const MOST: usize = 65_536;

/// What was last told of each path.
#[derive(Debug, Default)]
pub(crate) struct Echoes {
    told: BTreeMap<PathBuf, Stamp>,
}

impl Echoes {
    /// Whether this is news: the path was never told, or the host says something else of it now.
    pub(crate) fn news(&mut self, path: &Path, stamp: Stamp) -> bool {
        if self.told.get(path) == Some(&stamp) {
            return false;
        }
        if self.told.len() >= MOST {
            self.told.clear();
        }
        self.told.insert(path.to_owned(), stamp);
        true
    }

    /// Forgets everything under directories no longer watched.
    pub(crate) fn keep(&mut self, watched: impl Fn(&Path) -> bool) {
        self.told.retain(|path, _| watched(path));
    }
}

/// What the host says of a path right now (the link itself, not what it points at).
pub(crate) fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        meta.len(),
        inode(&meta),
    ))
}

#[cfg(unix)]
fn inode(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(not(unix))]
fn inode(_meta: &std::fs::Metadata) -> u64 {
    0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use super::*;

    fn at(secs: u64, len: u64, inode: u64) -> Stamp {
        Some((
            SystemTime::UNIX_EPOCH + Duration::from_secs(secs),
            len,
            inode,
        ))
    }

    #[test]
    fn a_change_is_told_once_and_its_echo_never() {
        let mut echoes = Echoes::default();
        let file = Path::new("/src/app.js");
        assert!(echoes.news(file, at(10, 5, 7)), "the edit");
        // The agent set the time to what it was: the host reports the path again, unchanged.
        for _ in 0..1000 {
            assert!(!echoes.news(file, at(10, 5, 7)), "the echo of the raise");
        }
        assert!(echoes.news(file, at(11, 5, 7)), "the next edit, same size");
        assert!(
            echoes.news(file, at(11, 6, 7)),
            "a write within the same clock tick"
        );
        assert!(
            echoes.news(file, at(11, 6, 8)),
            "a save by rename: another file under the name"
        );
    }

    #[test]
    fn a_path_that_is_gone_is_told_once_and_again_when_it_is_back() {
        let mut echoes = Echoes::default();
        let file = Path::new("/src/gone.js");
        assert!(echoes.news(file, at(1, 1, 1)));
        assert!(echoes.news(file, None), "the delete");
        assert!(
            !echoes.news(file, None),
            "the echo of the raise on its directory"
        );
        assert!(
            echoes.news(file, at(1, 1, 1)),
            "made again exactly as it was"
        );
    }

    #[test]
    fn the_memory_is_bounded_and_follows_what_is_watched() {
        let mut echoes = Echoes::default();
        for n in 0..=MOST {
            assert!(echoes.news(Path::new(&format!("/a/{n}")), at(1, 1, 1)));
        }
        assert!(echoes.told.len() <= MOST);
        echoes.news(Path::new("/b/kept"), at(1, 1, 1));
        echoes.keep(|path| path.starts_with("/b"));
        assert_eq!(echoes.told.len(), 1);
    }

    #[test]
    fn a_real_files_stamp_moves_with_a_write_and_not_with_a_look() {
        let dir = std::env::temp_dir().join(format!("doze-echo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f");
        std::fs::write(&file, "one").unwrap();
        let first = stamp(&file);
        assert_eq!(first, stamp(&file));
        std::fs::write(&file, "three").unwrap();
        assert_ne!(first, stamp(&file));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(stamp(&file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
