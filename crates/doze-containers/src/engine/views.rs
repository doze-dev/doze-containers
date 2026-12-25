//! Stored state as the control protocol shows it.

use doze_containers_proto::control::{ContainerPhase, ContainerView, Owner};
use doze_containers_proto::guest::{Answer, ContainerStats, Op};
use doze_fs::fs::Fs;

use super::Engine;
use crate::state::{ContainerRecord, WakeRecord};

/// How long a container's memory sample is told (`ContainerView::memory_bytes`): three of the load check's
/// looks. Older than that it is not what the container holds now, and it is left out.
pub(crate) const SAMPLE_KEPT: std::time::Duration = std::time::Duration::from_secs(90);

/// How long after a container's process starts its first memory sample is taken ([`Engine::first_sample`]): long
/// enough for a program to have loaded, soon enough that a list opened now shows it.
const FIRST_SAMPLE: std::time::Duration = std::time::Duration::from_secs(1);

/// What [`Engine::view`] takes from the running engine.
#[derive(Default)]
struct Live {
    idle_since_ms: Option<u64>,
    connections: Option<u32>,
}

/// The agent's last answer about every container, and when it came.
pub(crate) type SharedStats = Option<(std::time::Instant, Vec<ContainerStats>)>;

/// How long one answer serves those who ask about one container each: within one tick of a client that samples
/// every second, so each of its streams still gets a new sample at every tick.
const STATS_SHARED: std::time::Duration = std::time::Duration::from_millis(500);

impl<F: Fs> Engine<F> {
    /// One `stats` of the agent, and each container's memory kept from it as last sampled. Every `stats` the
    /// engine asks goes through here, so the list can show memory without asking for one of its own.
    pub(crate) fn sample(
        self: &std::sync::Arc<Self>,
        agent: &dyn crate::agent::Agent,
    ) -> Option<Vec<ContainerStats>> {
        let Ok(Answer::Stats(all)) = agent.call(Op::Stats) else {
            return None;
        };
        let at = std::time::Instant::now();
        {
            let mut inner = self.lock();
            for one in &all {
                if let Some(runtime) = inner.runtime.get_mut(&one.container) {
                    runtime.memory = Some((one.memory_bytes, at));
                }
            }
        }
        let ids: Vec<String> = all.iter().map(|s| s.container.clone()).collect();
        self.look_listening(agent, &ids, false);
        Some(all)
    }

    /// A second after a container's process starts (a start, a wake, a restart), one `stats` of the agent, and
    /// everyone listening is told the container with its memory: without it `memory_bytes` was absent until a
    /// meter or the load check next asked, up to 30 s on. Nothing is asked if that run has ended or the VM sleeps.
    pub(crate) fn first_sample(self: &std::sync::Arc<Self>, id: &str, generation: u64) {
        let (engine, id) = (std::sync::Arc::clone(self), id.to_owned());
        self.timers.after(FIRST_SAMPLE, move || {
            let agent = {
                let inner = engine.lock();
                let same = inner
                    .runtime
                    .get(&id)
                    .is_some_and(|r| r.generation == generation && r.ticket.is_some());
                inner.agent.clone().filter(|_| same)
            };
            let Some(agent) = agent else {
                return;
            };
            engine.look_listening(&*agent, std::slice::from_ref(&id), true);
            engine.later_looks(&id, generation);
            if engine.sample(&*agent).is_some() {
                let mut inner = engine.lock();
                engine.emit(&mut inner, crate::state::What::Container { id }, None);
            }
        });
    }

    /// A container as the control protocol shows it.
    #[must_use]
    pub fn view(&self, record: &ContainerRecord) -> ContainerView {
        // One hold of the names' lock: two in one expression would wait on each other.
        let (hostname, names) = {
            let held = self.names_lock();
            (held.host_of(&record.id), held.views_of(&record.id))
        };
        let (waking_for, frozen, sampled, live, listening, ready) = {
            let inner = self.lock();
            let runtime = inner.runtime.get(&record.id);
            (
                runtime
                    .and_then(|r| r.waking.clone())
                    .filter(|_| record.asleep),
                runtime.is_some_and(|r| r.frozen),
                runtime.and_then(|r| r.memory),
                Self::live(&inner, &record.id),
                runtime.and_then(|r| r.listening.as_ref().map(|(heard, _)| heard.clone())),
                Self::ready_view(&inner, &record.id),
            )
        };
        let phase = super::rouse::phase_of(record, waking_for.is_some(), frozen);
        let up = matches!(phase, ContainerPhase::Running | ContainerPhase::Dozing);
        let exited = phase == ContainerPhase::Exited;
        let ended = matches!(phase, ContainerPhase::Exited | ContainerPhase::Created);
        // What it holds while it runs or is frozen, if the engine has a sample of this run that is not old: one
        // it took for something else (a `stats` stream, the load check). Nothing is asked of the agent here.
        let memory_bytes = sampled
            .filter(|(_, at)| up && at.elapsed() <= SAMPLE_KEPT)
            .map(|(bytes, _)| bytes);
        ContainerView {
            id: record.id.clone(),
            name: record.name.clone(),
            image: record.image.clone(),
            image_digest: record.image_digest.clone(),
            phase,
            exit_code: record.exit_code,
            health: self
                .health_of(&record.id)
                .map(|h| h.status().as_str().to_owned()),
            stack: record.stack.clone(),
            owner: Owner::of(&record.request.labels),
            hostname,
            names,
            created_ms: record.created_ms,
            started_ms: record.started_ms,
            request: record.request.clone(),
            sleep: record.sleep,
            slept_at_ms: record.slept_ms.filter(|_| record.asleep),
            last_memory_bytes: record.last_memory_bytes,
            wakes: record.wakes,
            memory_bytes,
            last_wake: record.last_wake.as_ref().map(WakeRecord::view),
            idle_since_ms: live
                .idle_since_ms
                .filter(|_| phase == ContainerPhase::Running),
            connections: live.connections.filter(|_| up),
            waking_for,
            // While it is stopped: `exited (1) 5m` counts from here.
            finished_ms: record.finished_ms.filter(|_| exited),
            stopped_by: record.stopped_by.clone().filter(|_| exited),
            killed_after_secs: record.killed_after_secs.filter(|_| exited),
            oom: exited.then_some(record.oom),
            // The last lists it was seen listening on: kept while it sleeps; not said once it has ended.
            loopback_only: listening
                .as_ref()
                .and_then(|h| h.loopback.clone())
                .filter(|_| !ended),
            listening: listening.map(|h| h.open).filter(|_| !ended),
            ready: ready.filter(|_| up),
        }
    }

    /// What only the running engine knows of a container: its idle clock (while nothing it carries or runs keeps
    /// it in use) and the connections carried to its published ports (when it has any the engine relays).
    fn live(inner: &super::Inner<F>, id: &str) -> Live {
        let Some(runtime) = inner.runtime.get(id) else {
            return Live::default();
        };
        let exec = inner
            .execs
            .values()
            .any(|e| e.container == id && e.in_use());
        let idle_since_ms = runtime
            .service
            .as_ref()
            .and_then(doze_containers_policy::Service::idle_since)
            .filter(|_| runtime.carrying == 0 && !exec);
        let relayed = inner.listeners.get(id).is_some_and(|l| !l.is_empty());
        Live {
            idle_since_ms,
            connections: relayed.then_some(runtime.carrying),
        }
    }

    /// A container's log.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn log(&self, id: &str) -> std::io::Result<std::sync::Arc<crate::logs::ContainerLog<F>>> {
        self.logs.of(id)
    }

    /// What a follower of a container's log does once the log's process has ended and all of it was read. A
    /// sleeper is running to its clients, and its next process writes to the same log: its follower stays, as
    /// it stays while the container is frozen. The record alone says so, and it covers the wake too: a wake
    /// calls the container running before the new process's output is carried, and a follower that looked in
    /// that gap used to leave as if the container had stopped.
    #[must_use]
    pub fn log_goes_on(&self, id: &str) -> super::Following {
        use super::Following;
        let inner = self.lock();
        match inner.store.containers.get(id) {
            Some(record) if record.asleep => Following::Asleep,
            Some(record) if Self::is_up(record) => Following::Between,
            _ => Following::Ended,
        }
    }

    /// A container's hub, for an attachment.
    #[must_use]
    pub fn hub_of(&self, id: &str) -> std::sync::Arc<super::Hub> {
        self.hub(id)
    }

    /// The process id (in the guest) of a container's first process, while it runs.
    #[must_use]
    pub fn pid_of(&self, id: &str) -> u32 {
        self.lock()
            .runtime
            .get(id)
            .filter(|r| r.ticket.is_some())
            .map_or(0, |r| r.pid)
    }

    /// What a running container uses right now, asked of the agent; `None` when the VM sleeps or it does not run.
    #[must_use]
    pub fn stats(self: &std::sync::Arc<Self>, id: &str) -> Option<ContainerStats> {
        // One asker per container (`docker stats` opens a stream for each): they share one answer of the agent,
        // which is about all of them. The lock is held while the agent is asked, so those that come meanwhile
        // wait for that answer and do not ask for another. Before, 20 containers shown were 400 container
        // samples a second in the guest.
        let mut shared = self
            .shared_stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fresh = shared
            .as_ref()
            .filter(|(at, _)| at.elapsed() < STATS_SHARED);
        let all = match fresh {
            Some((_, all)) => all.clone(),
            None => {
                *shared = None;
                let all = self.stats_all()?;
                *shared = Some((std::time::Instant::now(), all.clone()));
                all
            }
        };
        all.into_iter().find(|s| s.container == id)
    }

    /// What every running container uses, asked of the agent in one request; `None` while the VM sleeps (nothing
    /// is woken, and nothing is asked). Asking is not a use: it moves no idle clock.
    #[must_use]
    pub fn stats_all(self: &std::sync::Arc<Self>) -> Option<Vec<ContainerStats>> {
        let agent = self.lock().agent.clone()?;
        self.sample(&*agent)
    }

    /// A small blob of the store (a config, a manifest), whole.
    ///
    /// # Errors
    /// It is not there, or the disk refuses.
    pub fn blob(&self, digest: &doze_oci::Digest) -> Result<Vec<u8>, doze_containers_proto::Fault> {
        self.blobs()
            .read(digest, doze_oci::MAX_CONFIG_BYTES)
            .map_err(super::host)
    }

    /// A blob's size, if the store has it.
    #[must_use]
    pub fn blob_size(&self, digest: &doze_oci::Digest) -> Option<u64> {
        self.blobs().size(digest).ok().flatten()
    }
}
