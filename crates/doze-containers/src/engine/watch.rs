//! Files changed on the Mac under a directory containers bind: the guest's kernel hears nothing of them (virtio-fs
//! has no notifications), so each change is told to the agent (`file-events`), which has the guest's kernel look the
//! names up again and raise the inotify events a change made in the guest would have raised: create, delete, move,
//! modify (`/dev/doze-fsnotify`, `assets/kernel/doze-fsnotify.patch`). Nothing is written to the Mac's files.
//!
//! FSEvents (through `notify`) watches every shared directory; paths are gathered for [`GATHER`] and sent in one
//! request. Nothing here wakes the VM: with no agent, the changes are dropped (a container that wakes reads the
//! files as they are). A write the guest itself made comes back as an event too and is told once, and a change both
//! FSEvents and the poller report is told once (`watch/echo.rs`).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_fs::fs::Fs;
use notify::{EventKind, RecursiveMode, Watcher};

use super::Engine;

mod echo;

/// How long changes are gathered before they are sent.
const GATHER: Duration = Duration::from_millis(50);
/// The most paths in one request; past it, the directories themselves are sent, and a watcher hears only that the
/// directory changed. 2,000 new files in one folder were told in one request and heard by every watcher (STATUS.md,
/// "File events").
const MOST: usize = 4096;

/// The watcher and what it watches.
#[derive(Default)]
pub(crate) struct Watch {
    watcher: Option<notify::RecommendedWatcher>,
    watched: BTreeSet<String>,
    gate: Arc<Gate>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.gate.end();
    }
}

/// What the poller waits on. With nothing watched, or no VM, it has nothing to look at and waits here for as
/// long as that lasts, on no timer: it is told when the watched set changes and when a VM comes up. (It used to
/// wake every second for the daemon's life once any container had bound a folder.)
#[derive(Debug, Default)]
pub(crate) struct Gate {
    /// How often it has been told, and whether the engine is gone.
    told: Mutex<(u64, bool)>,
    changed: Condvar,
}

impl Gate {
    /// Something the poller goes by has changed.
    fn tell(&self) {
        self.told.lock().unwrap_or_else(PoisonError::into_inner).0 += 1;
        self.changed.notify_all();
    }

    fn end(&self) {
        self.told.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }

    fn told(&self) -> u64 {
        self.told.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// Waits until told again after `seen`, and no longer than `at_most` when one is given. `false`: the engine
    /// is gone.
    fn wait(&self, seen: u64, at_most: Option<Duration>) -> bool {
        let told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let quiet = |told: &mut (u64, bool)| told.0 == seen && !told.1;
        let told = match at_most {
            Some(most) => {
                let waited = self.changed.wait_timeout_while(told, most, quiet);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
            None => {
                let waited = self.changed.wait_while(told, quiet);
                waited.unwrap_or_else(PoisonError::into_inner)
            }
        };
        !told.1
    }
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("watched", &self.watched)
            .finish_non_exhaustive()
    }
}

impl<F: Fs> Engine<F> {
    /// The directories watched now.
    fn watched(&self) -> BTreeSet<String> {
        let watch = self.watch.lock().unwrap_or_else(PoisonError::into_inner);
        watch.watched.clone()
    }

    /// A VM has come up: the poller, which waits while there is none, looks again. Never called with the engine's
    /// lock held: `rewatch` holds this one's across a slow registration.
    pub(crate) fn tell_poller(&self) {
        let watch = self.watch.lock().unwrap_or_else(PoisonError::into_inner);
        watch.gate.tell();
    }

    /// Makes the watched directories the shared ones.
    #[allow(clippy::print_stderr)] // WHY: a directory that cannot be watched is said in the daemon's log
    pub(crate) fn rewatch(self: &Arc<Self>) {
        let dirs: BTreeSet<String> = self.lock().shares.keys().cloned().collect();
        let mut watch = self.watch.lock().unwrap_or_else(PoisonError::into_inner);
        if watch.watcher.is_none() {
            if dirs.is_empty() {
                return;
            }
            let (tx, rx) = channel::<PathBuf>();
            let polled = tx.clone();
            let made = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                    )
                {
                    for path in event.paths {
                        let _ = tx.send(path);
                    }
                }
            });
            let watcher = match made {
                Ok(watcher) => watcher,
                Err(e) => {
                    eprintln!("file-events: no watcher: {e}");
                    return;
                }
            };
            let engine = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("file-events".into())
                .stack_size(256 * 1024)
                .spawn(move || tell(&engine, &rx));
            if spawned.is_err() {
                return;
            }
            let (engine, gate) = (Arc::downgrade(self), Arc::clone(&watch.gate));
            let _ = std::thread::Builder::new()
                .name("file-poll".into())
                .stack_size(256 * 1024)
                .spawn(move || poll(&engine, &gate, &polled));
            watch.watcher = Some(watcher);
        }
        let Watch {
            watcher,
            watched,
            gate,
        } = &mut *watch;
        let Some(watcher) = watcher.as_mut() else {
            return;
        };
        for gone in watched.difference(&dirs) {
            let _ = watcher.unwatch(std::path::Path::new(gone));
        }
        for new in dirs.difference(watched) {
            match watcher.watch(std::path::Path::new(new), RecursiveMode::Recursive) {
                Ok(()) => eprintln!("file-events: watching {new}"),
                Err(e) => eprintln!("file-events: {new} not watched: {e}"),
            }
        }
        *watched = dirs;
        gate.tell();
    }
}

/// How often a small bound tree is looked at by the poller.
const POLL: std::time::Duration = std::time::Duration::from_secs(1);
/// The most entries a tree may have for the poller to look at it; a larger one relies on FSEvents alone.
const POLL_MOST: usize = 1_000;

type Seen = std::collections::BTreeMap<PathBuf, (std::time::SystemTime, u64)>;

/// What is under `dir`, to `POLL_MOST` entries; `None` past it.
fn snapshot(dir: &std::path::Path) -> Option<Seen> {
    // Not a folder macOS would ask the person about: FSEvents needs no leave, a walk does.
    if super::binds::asked_for(dir) {
        return None;
    }
    let mut seen = Seen::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() && !super::binds::asked_for(&path) {
                todo.push(path.clone());
            }
            seen.insert(
                path,
                (meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len()),
            );
            if seen.len() > POLL_MOST {
                return None;
            }
        }
    }
    Some(seen)
}

/// The poller: FSEvents on a busy Mac took 3 to 10 s to report a change (fseventsd near 100 % CPU); a bound tree
/// of at most [`POLL_MOST`] entries is also looked at every [`POLL`], and what changed is told at once. A tree
/// larger than that is left to FSEvents. With no tree it may look at, or no VM to tell, it waits at its
/// [`Gate`] and not on a timer. Ends with the engine.
fn poll<F: Fs>(engine: &Weak<Engine<F>>, gate: &Gate, tx: &std::sync::mpsc::Sender<PathBuf>) {
    let mut last: std::collections::BTreeMap<String, Option<Seen>> =
        std::collections::BTreeMap::new();
    loop {
        let seen = gate.told();
        let Some(strong) = engine.upgrade() else {
            return;
        };
        #[cfg(test)]
        crate::testkit::wakes::woke(&strong, "file-poll");
        let dirs = strong
            .watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .watched
            .clone();
        let awake = strong.lock().agent.is_some();
        drop(strong);
        last.retain(|d, _| dirs.contains(d));
        for dir in &dirs {
            // A tree found too large once is not walked again.
            if matches!(last.get(dir), Some(None)) || !awake {
                continue;
            }
            let now = snapshot(std::path::Path::new(dir));
            if let (Some(Some(before)), Some(after)) = (last.get(dir), &now) {
                for (path, stamp) in after {
                    if before.get(path) != Some(stamp) {
                        let _ = tx.send(path.clone());
                    }
                }
                for path in before.keys().filter(|p| !after.contains_key(*p)) {
                    let _ = tx.send(path.clone());
                }
            }
            last.insert(dir.clone(), now);
        }
        // A timer only while there is something to look at again.
        let looking = awake && dirs.iter().any(|d| !matches!(last.get(d), Some(None)));
        if !gate.wait(seen, looking.then_some(POLL)) {
            return;
        }
    }
}

/// Gathers changed paths and tells the agent, until the engine is gone.
#[allow(clippy::print_stderr)] // WHY: a refusal goes to the daemon's log
fn tell<F: Fs>(engine: &Weak<Engine<F>>, rx: &Receiver<PathBuf>) {
    let mut echoes = echo::Echoes::default();
    while let Ok(first) = rx.recv() {
        let mut paths = BTreeSet::from([first]);
        while let Ok(more) = rx.recv_timeout(GATHER) {
            paths.insert(more);
            if paths.len() > MOST * 4 {
                break;
            }
        }
        let Some(engine) = engine.upgrade() else {
            return;
        };
        engine.look_for_replaced();
        let agent = engine.lock().agent.clone();
        let watched = engine.watched();
        drop(engine);
        echoes.keep(|path| watched.iter().any(|dir| path.starts_with(dir)));
        // With no agent the paths are still remembered: what a container that wakes later reads is the file as
        // it is, and the host's late report of it is not news.
        let mut paths: Vec<String> = paths
            .iter()
            .filter(|path| echoes.news(path, echo::stamp(path)))
            .map(|p| p.display().to_string())
            .collect();
        let Some(agent) = agent else {
            continue;
        };
        if paths.is_empty() {
            continue;
        }
        if paths.len() > MOST {
            // A great many at once (a checkout, a build): the directories that hold them stand for them.
            let dirs: BTreeSet<String> = paths
                .iter()
                .filter_map(|p| {
                    std::path::Path::new(p)
                        .parent()
                        .map(|d| d.display().to_string())
                })
                .collect();
            paths = dirs.into_iter().take(MOST).collect();
        }
        let count = paths.len();
        match agent.call(Op::FileEvents { paths }) {
            Ok(answer) => eprintln!("file-events: {count} paths told: {answer:?}"),
            Err(f) => eprintln!("file-events: {count} paths not told: {}", f.message),
        }
    }
}
