//! Files changed on the Mac under a directory containers bind: the guest's kernel hears nothing of them (virtio-fs
//! has no notifications), so each change is told to the agent (`file-events`), which raises the inotify event a
//! program in the container waits for (a dev server that reloads, a test runner that watches).
//!
//! FSEvents (through `notify`) watches every shared directory; paths are gathered for [`GATHER`] and sent in one
//! request. Nothing here wakes the VM: with no agent, the changes are dropped (a container that wakes reads the
//! files as they are). A write the guest itself made comes back as an event too; the extra modify is harmless.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_fs::fs::Fs;
use notify::{EventKind, RecursiveMode, Watcher};

use super::Engine;

/// How long changes are gathered before they are sent.
const GATHER: Duration = Duration::from_millis(50);
/// The most paths in one request; past it, the directories themselves are sent.
const MOST: usize = 512;

/// The watcher and what it watches.
#[derive(Default)]
pub(crate) struct Watch {
    watcher: Option<notify::RecommendedWatcher>,
    watched: BTreeSet<String>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("watched", &self.watched)
            .finish_non_exhaustive()
    }
}

impl<F: Fs> Engine<F> {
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
            watch.watcher = Some(watcher);
        }
        let Watch { watcher, watched } = &mut *watch;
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
    }
}

/// Gathers changed paths and tells the agent, until the engine is gone.
#[allow(clippy::print_stderr)] // WHY: a refusal goes to the daemon's log
fn tell<F: Fs>(engine: &Weak<Engine<F>>, rx: &Receiver<PathBuf>) {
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
        let agent = engine.lock().agent.clone();
        let Some(agent) = agent else {
            continue;
        };
        let mut paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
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
