//! An engine that was away, or a VM that is new: the stored state and what the agent holds are made to agree.

use std::sync::Arc;
use std::time::Instant;

use doze_containers_proto::guest::{Answer, ContainerState, Listing, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::vm::LOST;
use super::{Engine, fault};
use crate::agent::Agent;
use crate::state::Phase;
use crate::util::now_ms;

impl<F: Fs> Engine<F> {
    /// Brings the stored state and what the agent holds into agreement: what an engine that was away must do
    /// (`list`), and what a fresh VM implies (nothing runs).
    pub(crate) fn reconcile(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        existed: bool,
    ) -> Result<(), Fault> {
        let listed = match agent.call(Op::List)? {
            Answer::Listed(listed) => listed,
            other => {
                return Err(fault(
                    ErrorCode::Protocol,
                    format!("`list` answered {other:?}"),
                ));
            }
        };
        let mut running = Vec::new();
        for listing in &listed {
            if !self
                .lock()
                .store
                .containers
                .contains_key(&listing.container)
            {
                // A container this engine does not know: removed while nobody was connected.
                let container = listing.container.clone();
                let _ = agent.call(Op::Signal {
                    container: container.clone(),
                    signal: 9,
                    all: true,
                });
                let _ = agent.call(Op::Release {
                    container,
                    volumes: Vec::new(),
                });
                continue;
            }
            self.lock().held.insert(listing.container.clone());
            if self.adopt(agent, listing) {
                running.push(listing.container.clone());
            }
        }
        let stale: Vec<String> = {
            let inner = self.lock();
            let alive = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused)
                    && !c.asleep
                    && !running.contains(&c.id)
            };
            inner
                .store
                .containers
                .values()
                .filter(alive)
                .map(|c| c.id.clone())
                .collect()
        };
        for id in stale {
            let exited = listed
                .iter()
                .find(|l| l.container == id)
                .and_then(|l| l.exited);
            let (code, oom) = exited.unwrap_or((LOST, false));
            self.exited(&id, None, code, oom);
        }
        if !existed {
            self.release_pending(agent);
            if self.config.hosted {
                self.release_strays(agent);
            }
        }
        Ok(())
    }

    /// On a Linux host the agent's data directory is on this machine: a writable layer there whose container
    /// this engine has no record of is released. That is what an agent killed while it released a removed
    /// container leaves (on a host the release runs on a thread of its own after the answer, and the record goes
    /// with the answer), and what a container killed half made leaves. Once per new agent; the agent removes the
    /// directory as it does for any container it does not hold.
    fn release_strays(&self, agent: &Arc<dyn Agent>) {
        let Ok(entries) = std::fs::read_dir(self.config.data.join("host").join("containers"))
        else {
            return;
        };
        let strays: Vec<String> = {
            let inner = self.lock();
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()))
                .filter(|name| !inner.store.containers.contains_key(name))
                .collect()
        };
        for container in strays {
            let _ = agent.call(Op::Release {
                container,
                volumes: Vec::new(),
            });
        }
    }

    /// Takes up a container the agent says is running: its stream is connected again and it holds the VM.
    fn adopt(self: &Arc<Self>, agent: &Arc<dyn Agent>, listing: &Listing) -> bool {
        if !matches!(
            listing.state,
            ContainerState::Running | ContainerState::Paused
        ) {
            return false;
        }
        let Some(first) = listing.processes.iter().find(|p| p.first) else {
            return false;
        };
        let id = listing.container.clone();
        let mut inner = self.lock();
        let Some(mut record) = inner.store.containers.get(&id).cloned() else {
            return false;
        };
        let already = inner.runtime.get(&id).is_some_and(|r| r.ticket.is_some());
        if already {
            return true;
        }
        record.phase = if listing.state == ContainerState::Paused {
            Phase::Paused
        } else {
            Phase::Running
        };
        record.ticket = Some(first.stdio.0.clone());
        // The record may be older than the process (a daemon that died between the agent's answer and its own
        // write): what it says of an earlier exit is not about this run.
        record.exit_code = None;
        record.finished_ms = None;
        record.asleep = false;
        record.started_ms = record.started_ms.or(Some(now_ms()));
        let tty = record.request.tty;
        let _ = inner.store.put_container(record, false);
        let runtime = inner.runtime.entry(id.clone()).or_default();
        runtime.generation += 1;
        runtime.ticket = Some(first.stdio.clone());
        runtime.pid = first.pid;
        runtime.started = Some(Instant::now());
        let _ = inner.vm.hold(now_ms());
        drop(inner);
        self.spawn_pump(agent, &id, &first.stdio, tty);
        true
    }
}
