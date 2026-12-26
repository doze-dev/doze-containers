//! Taking a container away: out of the guest, the logs and the state.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Engine, fault, host};
use crate::state::{ContainerRecord, Garbage};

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
        let id = self.resolve(name)?;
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
        let unshared = Self::unshared(&self.lock(), id, &anonymous);
        // Held while the agent releases it, if the VM is awake (it is never woken for this): a stopped container
        // keeps no VM up, and a release cut short by the warm window's end left the writable layer for good,
        // with no note of it for the next wake.
        let hold = self.hold_awake_vm();
        match &hold {
            Some(hold) => {
                let agent = hold.agent();
                // Held or not. An agent that does not hold the container (the agent that prepared it has gone:
                // killed on a Linux host, or a VM that slept and woke since) still clears its writable layer and
                // the anonymous volumes named from the data disk. Before 3 Dec only a held container was
                // released, and `rm` of any other left its writable layer there for good: 20 directories
                // (150 MB) after the kill tests on Linux 6.8. The volumes named are only those no other
                // container uses: an agent that does not hold those containers cannot tell.
                let _ = agent.call(Op::Release {
                    container: id.clone(),
                    volumes: unshared,
                });
            }
            None if record.started_ms.is_some() => {
                // Its writable layer is on the data disk of a VM that sleeps: released at the next wake.
                let mut inner = self.lock();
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
                inner.store.garbage.push(Garbage {
                    id: id.clone(),
                    layers,
                    volumes: unshared,
                });
                inner.store.save_garbage().map_err(host)?;
            }
            None => {}
        }
        self.close_ports(id);
        self.net_leave(id);
        self.needs_gone(&mut self.lock(), id);
        // A follower of the log of a container that slept waits for a process that will not come.
        if let Ok(log) = self.logs.of(id) {
            log.nudge();
        }
        let _ = self.logs.remove(id);
        let mut inner = self.lock();
        Self::note_volumes_used(&mut inner, id);
        Self::forget_volumes(&mut inner, id, &anonymous);
        inner.held.remove(id);
        inner.runtime.remove(id);
        let _ = inner.hubs.remove(id).inspect(|hub| hub.close());
        inner.locks.remove(id);
        inner.execs.retain(|_, e| e.container != *id);
        if inner.departed.len() > 512 {
            inner.departed.clear();
        }
        inner
            .departed
            .insert(id.clone(), record.exit_code.unwrap_or(0));
        inner.store.remove_container(id).map_err(host)?;
        self.emit_container(&mut inner, record, "destroy");
        drop(inner);
        self.unshare_unused();
        Ok(())
    }

    /// A container that ran is going: the volumes it mounted were last used when it last stopped (or fell
    /// asleep; failing both, when it last started, which is never later than the truth). One that never started
    /// mounted nothing.
    fn note_volumes_used(inner: &mut super::Inner<F>, id: &str) {
        let Some(record) = inner.store.containers.get(id) else {
            return;
        };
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

    /// Of a removed container's anonymous volumes, those no other container uses.
    fn unshared(inner: &super::Inner<F>, id: &str, anonymous: &[String]) -> Vec<String> {
        if anonymous.is_empty() {
            return Vec::new();
        }
        let others: Vec<&ContainerRecord> = inner
            .store
            .containers
            .values()
            .filter(|c| c.id != id)
            .collect();
        anonymous
            .iter()
            .filter(|v| !others.iter().any(|c| c.anonymous_volumes.contains(v)))
            .cloned()
            .collect()
    }

    /// The records of a removed container's anonymous volumes go with it.
    fn forget_volumes(inner: &mut super::Inner<F>, id: &str, anonymous: &[String]) {
        if !anonymous.is_empty() {
            // A volume another container still mounts stays (the agent keeps it too).
            let free = Self::unshared(inner, id, anonymous);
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
        let garbage = std::mem::take(&mut self.lock().store.garbage);
        if garbage.is_empty() {
            return;
        }
        for item in &garbage {
            let layers = item.layers.iter().map(|l| self.layer_source(l)).collect();
            let _ = agent.call(Op::Prepare {
                container: item.id.clone(),
                layers,
                read_only: false,
            });
            let _ = agent.call(Op::Release {
                container: item.id.clone(),
                volumes: item.volumes.clone(),
            });
        }
        super::written(self.lock().store.save_garbage(), "the layers to release");
    }
}
