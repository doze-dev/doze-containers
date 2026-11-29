//! Taking a container away: out of the guest, the logs and the state.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Engine, fault, host};
use crate::state::{ContainerRecord, Garbage, images};

impl<F: Fs> Engine<F> {
    /// `container.remove`.
    ///
    /// # Errors
    /// `conflict` for a running container without `force`, in Docker's words.
    pub fn remove(self: &Arc<Self>, name: &str, force: bool, _volumes: bool) -> Result<(), Fault> {
        let id = self.resolve(name)?;
        let lock = self.container_lock(&id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Ok(record) = self.inspect(&id) else {
            return Ok(());
        };
        if Self::is_up(&record) {
            if !force {
                let message = format!(
                    "cannot remove container \"{}\": container is running: stop the container before removing or force remove",
                    record.name
                );
                return Err(fault(ErrorCode::Conflict, message));
            }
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
        self.forget(&record)
    }

    /// Takes a stopped container out of the guest, the logs and the state.
    pub(crate) fn forget(self: &Arc<Self>, record: &ContainerRecord) -> Result<(), Fault> {
        let id = &record.id;
        let (agent, held) = {
            let inner = self.lock();
            (inner.agent.clone(), inner.held.contains(id))
        };
        match agent {
            Some(agent) if held => {
                let _ = agent.call(Op::Release {
                    container: id.clone(),
                    volumes: Vec::new(),
                });
            }
            Some(_) => {}
            None if record.started_ms.is_some() => {
                // Its writable layer is on the data disk of a VM that sleeps: released at the next wake.
                let mut inner = self.lock();
                let layers = inner
                    .store
                    .images
                    .iter()
                    .find(|i| i.digest == record.image_digest)
                    .map(|i| {
                        i.layers
                            .iter()
                            .map(|l| images::layer_file(&l.chain))
                            .collect()
                    })
                    .unwrap_or_default();
                inner.store.garbage.push(Garbage {
                    id: id.clone(),
                    layers,
                });
                inner.store.save_garbage().map_err(host)?;
            }
            None => {}
        }
        self.close_ports(id);
        self.net_leave(id);
        let _ = self.logs.remove(id);
        let mut inner = self.lock();
        inner.held.remove(id);
        inner.runtime.remove(id);
        inner.hubs.remove(id);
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
        Ok(())
    }

    /// Releases what containers removed while the VM slept left on its data disk.
    pub(crate) fn release_pending(&self, agent: &Arc<dyn crate::agent::Agent>) {
        let garbage = std::mem::take(&mut self.lock().store.garbage);
        if garbage.is_empty() {
            return;
        }
        for item in &garbage {
            let layers = item
                .layers
                .iter()
                .map(|l| doze_containers_proto::guest::LayerSource::File {
                    path: format!("/layers/{l}"),
                })
                .collect();
            let _ = agent.call(Op::Prepare {
                container: item.id.clone(),
                layers,
                read_only: false,
            });
            let _ = agent.call(Op::Release {
                container: item.id.clone(),
                volumes: Vec::new(),
            });
        }
        let _ = self.lock().store.save_garbage();
    }
}
