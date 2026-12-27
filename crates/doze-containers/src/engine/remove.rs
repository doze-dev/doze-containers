//! Taking a container away: out of the guest, the logs and the state.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Engine, fault, host};
use crate::state::{ContainerRecord, Garbage};

/// How long after a refusal the agent is asked again to release a container, and how often. It ends what the container
/// left within about two seconds of the first refusal.
const RELEASE_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 3_000 });
const RELEASE_TRIES: u32 = 3;

/// Whether the agent holds the container still, because something of it has not ended.
fn refused(released: &Result<doze_containers_proto::guest::Answer, Fault>) -> bool {
    matches!(released, Err(why) if why.code == ErrorCode::Conflict)
}

impl<F: Fs> Engine<F> {
    /// `container.remove`.
    ///
    /// # Errors
    /// `conflict` for a running or sleeping container without `force`, in Docker's words.
    pub fn remove(self: &Arc<Self>, name: &str, force: bool, volumes: bool) -> Result<(), Fault> {
        self.remove_by(name, force, volumes, None)
    }

    /// [`Engine::remove`], saying who stopped a running one it removes (as [`Engine::stop_by`]), so its exit on
    /// the way out is a stop: not a crash to a stack's daemon, and not one its restart policy answers.
    ///
    /// # Errors
    /// As [`Engine::remove`].
    pub fn remove_by(
        self: &Arc<Self>,
        name: &str,
        force: bool,
        volumes: bool,
        by: Option<String>,
    ) -> Result<(), Fault> {
        let id = match self.resolve(name) {
            Ok(id) => id,
            Err(why) => return self.remove_aside(name, force).unwrap_or(Err(why)),
        };
        let lock = self.container_lock(&id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Ok(record) = self.inspect(&id) else {
            return Ok(());
        };
        let up = Self::is_up(&record);
        // A sleeper is running to Docker's clients, and wakes on its next connection: it is not removed unasked
        // either. Its words keep "container is running", which the command line reads to suggest `rm -f`.
        if !force && (up || record.asleep) {
            let asleep = if record.asleep { " (asleep)" } else { "" };
            let message = format!(
                "cannot remove container \"{}\": container is running{asleep}: stop the container before removing or force remove",
                record.name
            );
            return Err(fault(ErrorCode::Conflict, message));
        }
        if up {
            // On the record as it is now; one that has ended by itself since is left as its exit wrote it.
            let by = Some(super::stacked::who(by));
            self.change(&id, false, |record, _| {
                if !Self::is_up(record) {
                    return false;
                }
                record.user_stopped = true;
                record.stopped_by = by;
                true
            })?;
            // The guard must not outlive this line: the wait below takes the lock again.
            let agent = self.lock().agent.clone();
            if let Some(agent) = agent {
                let _ = agent.call(Op::Thaw {
                    container: id.clone(),
                });
                let _ = agent.call(Op::Signal {
                    container: id.clone(),
                    signal: 9,
                    all: true,
                });
                let _ = self.wait_until(&id, Duration::from_secs(10), |_, r| !Self::is_up(r));
            }
        }
        self.forget_with(&record, volumes || record.auto_remove)
    }

    /// Takes a stopped container out of the guest, the logs and the state.
    pub(crate) fn forget(self: &Arc<Self>, record: &ContainerRecord) -> Result<(), Fault> {
        self.forget_with(record, record.auto_remove)
    }

    /// The same, saying whether the container's anonymous volumes go with it (`rm -v`, `--rm`).
    fn forget_with(self: &Arc<Self>, record: &ContainerRecord, volumes: bool) -> Result<(), Fault> {
        let anonymous = if volumes {
            record.anonymous_volumes.clone()
        } else {
            Vec::new()
        };
        let id = &record.id;
        // Marked until the record is gone: a container made meanwhile on one of them waits, and is not given a volume
        // that goes.
        let marked = {
            let mut inner = self.lock();
            self.mark_removing(&mut inner, &anonymous, Some(id))
        };
        let unshared = marked.names.clone();
        // Held while the agent releases it, if the VM is awake (it is never woken for this): a stopped container
        // keeps no VM up, and a release cut short by the warm window's end left the writable layer for good,
        // with no note of it for the next wake.
        let hold = self.hold_awake_vm();
        let unreleased = match &hold {
            Some(hold) => {
                let agent = hold.agent();
                // Held or not. An agent that does not hold the container (the agent that prepared it has gone:
                // killed on a Linux host, or a VM that slept and woke since) still clears its writable layer and
                // the anonymous volumes named from the data disk. Once only a held container was
                // released, and `rm` of any other left its writable layer there for good: 20 directories
                // (150 MB) after the kill tests on Linux 6.8. The volumes named are only those no other
                // container uses: an agent that does not hold those containers cannot tell.
                let released = agent.call(Op::Release {
                    container: id.clone(),
                    volumes: unshared.clone(),
                });
                // An exec of it is still ending (nobody reads its output): asked again in a moment, and at the latest
                // at the next wake.
                refused(&released)
            }
            // Its writable layer is on the data disk of a VM that sleeps: released at the next wake.
            None => record.started_ms.is_some(),
        };
        self.close_ports(id);
        self.net_leave(id);
        self.needs_gone(&mut self.lock(), id);
        // A follower of the log of a container that slept waits for a process that will not come.
        if let Ok(log) = self.logs.of(id) {
            log.nudge();
        }
        let mut inner = self.lock();
        let left = unreleased.then(|| Self::garbage_of(&inner, record, unshared));
        let stored = inner.store.containers.get(id).cloned();
        Self::forget_durably(&mut inner, id, left)?;
        if let Some(stored) = stored {
            Self::note_volumes_used(&mut inner, &stored);
        }
        Self::forget_volumes(&mut inner, &anonymous, &marked.names);
        inner.held.remove(id);
        Self::done_with_process(&mut inner, id);
        inner.runtime.remove(id);
        let _ = inner.hubs.remove(id).inspect(|hub| hub.close());
        inner.locks.remove(id);
        // Their processes ended with the container's. The agent may still tell an exit, when what nobody reads of the
        // output is thrown away; it finds no exec then, and would let go of nothing.
        self.execs_over(&mut inner, super::exec::KILLED, |of| of == id);
        inner.execs.retain(|_, e| e.container != *id);
        if inner.departed.len() > 512 {
            inner.departed.clear();
        }
        inner
            .departed
            .insert(id.clone(), record.exit_code.unwrap_or(0));
        self.emit_container(&mut inner, record, "destroy");
        drop(inner);
        let _ = self.logs.remove(id);
        if unreleased && hold.is_some() {
            self.release_later(id.clone(), RELEASE_TRIES);
        }
        self.unshare_unused();
        self.schedule_vm_tick();
        Ok(())
    }

    /// Takes the record of a removed container away, and first writes down what the guest still has to release of it
    /// (`left`). One hold of the engine's lock: an entry whose container has a record is one of a removal that did not
    /// come to its end, and is never released ([`Engine::to_release`]).
    fn forget_durably(
        inner: &mut super::Inner<F>,
        id: &str,
        left: Option<Garbage>,
    ) -> Result<(), Fault> {
        let noted = left.is_some();
        let done = match left {
            Some(left) => {
                inner.store.garbage.push(left);
                inner.store.save_garbage()
            }
            None => Ok(()),
        };
        let done = done.and_then(|()| inner.store.remove_container(id));
        if !inner.store.containers.contains_key(id) {
            // Gone. A flush that failed after that can only bring it back at a power cut, and then its files are kept.
            super::written(done, "a container's removal");
            return Ok(());
        }
        if noted {
            // The container is there still: so are its files.
            inner.store.garbage.retain(|g| g.id != id);
            super::written(inner.store.save_garbage(), "the layers to release");
        }
        done.map_err(host)
    }

    /// What the guest still has to release of a container that is being removed.
    fn garbage_of(
        inner: &super::Inner<F>,
        record: &ContainerRecord,
        volumes: Vec<String>,
    ) -> Garbage {
        let layers = if record.layer_files.is_empty() {
            inner
                .store
                .images
                .iter()
                .find(|i| i.digest == record.image_digest)
                .map(|i| {
                    i.layers
                        .iter()
                        .map(crate::state::LayerRecord::file_name)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            record.layer_files.clone()
        };
        Garbage {
            id: record.id.clone(),
            layers,
            volumes,
        }
    }

    /// The removed containers the guest still has to release. An entry whose container has a record is dropped: the engine
    /// died between the two writes of its removal, and to release it would delete the files of a container that exists.
    fn to_release(inner: &mut super::Inner<F>) -> Vec<Garbage> {
        let store = &mut inner.store;
        let had = store.garbage.len();
        store
            .garbage
            .retain(|g| !store.containers.contains_key(&g.id));
        if store.garbage.len() < had {
            super::written(store.save_garbage(), "the layers to release");
        }
        let mut garbage = store.garbage.clone();
        for item in &mut garbage {
            // A volume on record is somebody's: it was made again since, or its removal did not come to its end.
            item.volumes.retain(|v| {
                !inner.store.volumes.contains_key(v) && super::removing::users(inner, v).is_empty()
            });
        }
        garbage
    }

    /// [`Engine::to_release`], with the volumes that go marked as being removed.
    fn releasing(&self) -> (Vec<Garbage>, super::removing::Removing<'_, F>) {
        let mut inner = self.lock();
        let mut left = Self::to_release(&mut inner);
        let volumes: Vec<String> = left.iter().flat_map(|g| g.volumes.clone()).collect();
        let marked = self.mark_removing(&mut inner, &volumes, None);
        for item in &mut left {
            item.volumes.retain(|v| marked.names.contains(v));
        }
        (left, marked)
    }

    /// Those of `ids` are released.
    fn released(&self, ids: &[String]) {
        let mut inner = self.lock();
        inner.store.garbage.retain(|g| !ids.contains(&g.id));
        super::written(inner.store.save_garbage(), "the layers to release");
    }

    /// Asks the agent to release a container that is written down as removed, and again if something of it still ends.
    pub(super) fn release_now(self: &Arc<Self>, id: String) {
        self.release_after(Duration::ZERO, id, RELEASE_TRIES);
    }

    /// Asks the agent again to release a removed container it refused to, while the VM is awake: it is not woken or kept
    /// awake for this. What is left after `tries` waits for the next wake.
    fn release_later(self: &Arc<Self>, id: String, tries: u32) {
        self.release_after(RELEASE_AGAIN, id, tries);
    }

    fn release_after(self: &Arc<Self>, wait: Duration, id: String, tries: u32) {
        let engine = Arc::clone(self);
        self.timers.after(wait, move || {
            let (left, _marked) = engine.releasing();
            let left = left.into_iter().find(|g| g.id == id);
            let (Some(left), Some(hold)) = (left, engine.hold_awake_vm()) else {
                return;
            };
            let released = hold.agent().call(Op::Release {
                container: id.clone(),
                volumes: left.volumes,
            });
            match released {
                Err(why) if why.code == ErrorCode::NotFound => {}
                Ok(_) => {}
                Err(_) if tries > 1 => return engine.release_later(id, tries - 1),
                Err(_) => return,
            }
            engine.released(&[id]);
        });
    }

    /// A container that ran is going: the volumes it mounted were last used when it last stopped (or fell
    /// asleep; failing both, when it last started, which is never later than the truth). One that never started
    /// mounted nothing.
    fn note_volumes_used(inner: &mut super::Inner<F>, record: &ContainerRecord) {
        let Some(started) = record.started_ms else {
            return;
        };
        let until = record.finished_ms.or(record.slept_ms).unwrap_or(started);
        let named = record.request.mounts.iter().filter_map(|m| match m {
            doze_runspec::Mount::Volume { name: Some(n), .. } => Some(n.clone()),
            _ => None,
        });
        let names: Vec<String> = named
            .chain(record.anonymous_volumes.iter().cloned())
            .collect();
        if !names.is_empty() {
            inner.store.volumes_used(&names, until.max(started));
        }
    }

    /// The records of a removed container's anonymous volumes go with it: those in `free`, which no other container
    /// mounts.
    fn forget_volumes(inner: &mut super::Inner<F>, anonymous: &[String], free: &[String]) {
        if !anonymous.is_empty() {
            // Only the volumes that were written need the file written again; one another container keeps is
            // written from now on (it outlives the `--rm` container that made it).
            let mut written = false;
            for name in anonymous {
                if free.contains(name) {
                    written |= inner
                        .store
                        .volumes
                        .remove(name)
                        .is_some_and(|v| !v.ephemeral);
                } else if let Some(kept) = inner.store.volumes.get_mut(name) {
                    written |= std::mem::take(&mut kept.ephemeral);
                }
            }
            if written {
                super::written(inner.store.save_volumes(), "the volumes");
            }
        }
    }

    /// Releases what containers removed while the VM slept left on its data disk.
    pub(crate) fn release_pending(&self, agent: &Arc<dyn crate::agent::Agent>) {
        let (garbage, _marked) = self.releasing();
        if garbage.is_empty() {
            return;
        }
        let mut done = Vec::new();
        for item in garbage {
            let layers = item.layers.iter().map(|l| self.layer_source(l)).collect();
            let _ = agent.call(Op::Prepare {
                container: item.id.clone(),
                layers,
                read_only: false,
            });
            let released = agent.call(Op::Release {
                container: item.id.clone(),
                volumes: item.volumes,
            });
            if !refused(&released) {
                done.push(item.id);
            }
        }
        self.released(&done);
    }
}
