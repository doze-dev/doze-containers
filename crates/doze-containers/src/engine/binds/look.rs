//! Which of the shared folders are still there, asked before the device is given a new set: macOS refuses a whole set for
//! one folder that is gone. The folders are other containers' and may be on a disk that has died and never answers, so
//! a start asks on another thread, waits a second at the most, and does not ask again for one that has not answered yet.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long one start waits for all of them together. A disk that is there answers in microseconds.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 1000 });

type Asked = Arc<Mutex<BTreeSet<String>>>;

/// The folders that have been asked for and have not answered.
#[derive(Default)]
pub(crate) struct Looks(Asked);

/// What a look found, by the folders' paths.
#[derive(Default, Clone)]
pub(super) struct Found {
    /// No folder there: nothing, or a file.
    pub gone: BTreeSet<String>,
    /// No answer, or one that does not say (an error of the disk).
    pub silent: BTreeSet<String>,
}

impl Found {
    /// The names in a device's set of those that are not known to be there.
    pub(super) fn names(&self, dirs: &BTreeMap<String, String>) -> BTreeSet<String> {
        let lost = |dir: &String| self.gone.contains(dir) || self.silent.contains(dir);
        let names = dirs.iter().filter(|(_, dir)| lost(dir));
        names.map(|(name, _)| name.clone()).collect()
    }
}

/// Whether there is no folder at `dir`; `None` if that cannot be told.
pub(super) fn is_gone(dir: &str) -> Option<bool> {
    match std::fs::metadata(Path::new(dir)) {
        Ok(there) => Some(!there.is_dir()),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Some(true),
        Err(_) => None,
    }
}

impl Looks {
    pub(super) fn at(&self, dirs: Vec<String>) -> Found {
        self.with(dirs, is_gone)
    }

    /// Those that have not answered yet, without asking for any.
    pub(super) fn known(&self) -> Found {
        Found {
            silent: held(&self.0).clone(),
            ..Found::default()
        }
    }

    fn with(&self, dirs: Vec<String>, look: fn(&str) -> Option<bool>) -> Found {
        let mut found = self.known();
        let ask: Vec<String> = dirs
            .into_iter()
            .filter(|dir| !found.silent.contains(dir))
            .collect();
        if ask.is_empty() {
            return found;
        }
        // Silent until it has answered.
        found.silent.extend(ask.iter().cloned());
        let (tell, told) = channel();
        let asked = Arc::clone(&self.0);
        let _ = std::thread::Builder::new()
            .name("folders".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                for dir in ask {
                    held(&asked).insert(dir.clone());
                    let answer = look(&dir);
                    held(&asked).remove(&dir);
                    if tell.send((dir, answer)).is_err() {
                        return;
                    }
                }
            });
        let until = Instant::now() + PATIENCE;
        while let Ok((dir, answer)) =
            told.recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            if answer.is_some() {
                found.silent.remove(&dir);
            }
            if answer == Some(true) {
                found.gone.insert(dir);
            }
        }
        found
    }
}

fn held(asked: &Asked) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
    asked.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_does_not_answer_is_waited_for_once() {
        fn look(dir: &str) -> Option<bool> {
            if dir == "b-dead" {
                std::thread::sleep(Duration::from_millis(900));
            }
            Some(dir.ends_with("gone"))
        }
        let looks = Looks::default();
        let dirs = || ["a-gone", "b-dead", "c-gone"].map(String::from).to_vec();
        let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        let first = looks.with(dirs(), look);
        assert_eq!(first.gone, set(&["a-gone"]));
        assert_eq!(first.silent, set(&["b-dead", "c-gone"]));
        let from = Instant::now();
        let second = looks.with(dirs(), look);
        assert!(from.elapsed() < PATIENCE, "{:?}", from.elapsed());
        assert_eq!(second.gone, set(&["a-gone", "c-gone"]));
        assert_eq!(second.silent, set(&["b-dead"]));
        crate::testkit::eventually("it answers after all", || looks.known().silent.is_empty());
        assert!(looks.with(dirs(), look).silent.contains("b-dead"));
    }

    #[test]
    fn a_file_is_no_folder() {
        let top = std::env::temp_dir().join(format!("doze-look-{}", std::process::id()));
        std::fs::create_dir_all(&top).unwrap();
        std::fs::write(top.join("file"), "").unwrap();
        let at = |name: &str| is_gone(&top.join(name).display().to_string());
        assert_eq!(at(""), Some(false));
        assert_eq!(at("file"), Some(true));
        assert_eq!(at("none"), Some(true));
        assert_eq!(at("file/below"), Some(true));
        std::fs::remove_dir_all(&top).unwrap();
    }
}
