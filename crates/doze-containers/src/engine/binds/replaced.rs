//! What a running container binds, taken away or replaced on the Mac under it.
//!
//! A bind is made once, at the start, from the folder or file that was there; it does not follow the path (nor
//! does Docker's on Linux). When another takes the place, or nothing does, the container reads an empty folder or
//! "No such file or directory" and nothing in it says why. So its log does, once in a run for each bind. A
//! container that is frozen for being idle is put to sleep instead: its wake is a start, which binds what is there.
//!
//! Nothing looks on a timer for this: it is asked when the watcher of bound folders reports a change
//! (`engine/watch.rs`).

use std::path::Path;
use std::sync::{Arc, PoisonError};

use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::Shares;
use super::folder::Which;
use crate::engine::Engine;
use crate::engine::sleep::Asked;

/// One bind of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bound {
    pub(super) source: String,
    target: String,
    /// What it was made from.
    which: Which,
    /// The container's log says that it was replaced.
    told: bool,
}

impl Bound {
    fn replaced(&self) -> bool {
        Which::at(Path::new(&self.source)) != Some(self.which)
    }

    fn line(&self) -> String {
        let advice = if Path::new(&self.source).is_file() {
            " Editors and git replace a file when they save it: bind its folder to see each save."
        } else {
            ""
        };
        format!(
            "doze: {} was taken away or replaced on the Mac, and this run still has the old one at {}. Restart the container to have what is there now.{advice}\n",
            self.source, self.target
        )
    }
}

/// What a start that begins now binds. A shared folder is the one its share shows, whatever took its place since.
fn bound_by(request: &ContainerRequest, shares: &Shares) -> Vec<Bound> {
    let binds = request.mounts.iter().filter_map(|mount| match mount {
        Mount::Bind { source, target, .. } if !super::is_engine_socket(source) => {
            Some((source, target))
        }
        _ => None,
    });
    let known = binds.filter_map(|(source, target)| {
        let shown = shares.get(source).and_then(|name| Which::named(name));
        Some(Bound {
            source: source.clone(),
            target: target.clone(),
            which: shown.or_else(|| Which::at(Path::new(source)))?,
            told: false,
        })
    });
    known.collect()
}

impl<F: Fs> Engine<F> {
    /// Remembers what a run binds: at its start, and when a daemon takes it over.
    pub(crate) fn note_bound(&self, id: &str, request: &ContainerRequest) {
        if self.config.hosted {
            return;
        }
        let mut inner = self.lock();
        let bound = bound_by(request, &inner.shares);
        inner.runtime.entry(id.to_owned()).or_default().binds = bound;
    }

    /// Something changed under the bound folders: each running container whose folder or file is no longer the one
    /// it binds is told of it.
    pub(crate) fn look_for_replaced(self: &Arc<Self>) {
        let bound: Vec<(String, bool, Vec<Bound>)> = {
            let inner = self.lock();
            let runs = inner.runtime.iter().filter(|(_, r)| r.ticket.is_some());
            runs.map(|(id, r)| (id.clone(), r.frozen, r.binds.clone()))
                .collect()
        };
        for (id, frozen, mut binds) in bound {
            // Asked of the disk with the engine's lock let go.
            binds.retain(|b| !b.told && b.replaced());
            if binds.is_empty() {
                continue;
            }
            if !frozen {
                self.say_replaced(&id, &binds);
                continue;
            }
            // Its process may take its stop time to end: not on the watcher's thread.
            let engine = Arc::clone(self);
            let _ = std::thread::Builder::new()
                .name("replaced".into())
                .stack_size(512 * 1024)
                .spawn(move || engine.sleep_replaced(&id, &binds));
        }
    }

    /// Whether a bind of the run was replaced and its log says so.
    pub(crate) fn has_replaced(&self, id: &str) -> bool {
        let inner = self.lock();
        let run = inner.runtime.get(id);
        run.is_some_and(|r| r.binds.iter().any(|b| b.told))
    }

    fn sleep_replaced(self: &Arc<Self>, id: &str, binds: &[Bound]) {
        {
            let lock = self.container_lock(id);
            let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let (frozen, agent) = {
                let inner = self.lock();
                let frozen = inner.runtime.get(id).is_some_and(|r| r.frozen);
                (frozen, inner.agent.clone())
            };
            if let Some(agent) = agent.filter(|_| frozen) {
                let _ = self.put_to_sleep(id, &agent, Asked::IfUnused);
            }
        }
        // Used meanwhile, and so left awake with what it has.
        self.say_replaced(id, binds);
    }

    fn say_replaced(&self, id: &str, binds: &[Bound]) {
        let lines: Vec<String> = {
            let mut inner = self.lock();
            let asleep = inner.store.containers.get(id).is_none_or(|c| c.asleep);
            let run = inner.runtime.get_mut(id);
            let Some(run) = run.filter(|r| r.ticket.is_some() && !asleep) else {
                return;
            };
            // Those of this run: a start meanwhile has binds of its own.
            let mine = run.binds.iter_mut().filter(|b| binds.contains(b));
            mine.map(|bind| {
                bind.told = true;
                bind.line()
            })
            .collect()
        };
        for line in lines {
            self.say_in_log(id, &line);
        }
    }
}
