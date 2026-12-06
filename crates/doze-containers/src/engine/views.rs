//! Stored state as the control protocol shows it.

use doze_containers_proto::control::{ContainerPhase, ContainerView, DiskView};
use doze_containers_proto::guest::{Answer, ContainerStats, Op};
use doze_fs::fs::Fs;

use super::Engine;
use crate::state::{ContainerRecord, WakeRecord};

/// How long a container's memory sample is told (`ContainerView::memory_bytes`): three of the load check's
/// looks. Older than that it is not what the container holds now, and it is left out.
pub(crate) const SAMPLE_KEPT: std::time::Duration = std::time::Duration::from_secs(90);

impl<F: Fs> Engine<F> {
    /// One `stats` of the agent, and each container's memory kept from it as last sampled. Every `stats` the
    /// engine asks goes through here, so the list can show memory without asking for one of its own.
    pub(crate) fn sample(&self, agent: &dyn crate::agent::Agent) -> Option<Vec<ContainerStats>> {
        let Ok(Answer::Stats(all)) = agent.call(Op::Stats) else {
            return None;
        };
        let at = std::time::Instant::now();
        let mut inner = self.lock();
        for one in &all {
            if let Some(runtime) = inner.runtime.get_mut(&one.container) {
                runtime.memory = Some((one.memory_bytes, at));
            }
        }
        Some(all)
    }

    /// A container as the control protocol shows it.
    #[must_use]
    pub fn view(&self, record: &ContainerRecord) -> ContainerView {
        let (waking, frozen, sampled) = {
            let inner = self.lock();
            let runtime = inner.runtime.get(&record.id);
            (
                record.asleep && runtime.is_some_and(|r| r.waking.is_some()),
                runtime.is_some_and(|r| r.frozen),
                runtime.and_then(|r| r.memory),
            )
        };
        let phase = super::rouse::phase_of(record, waking, frozen);
        // What it holds while it runs or is frozen, if the engine has a sample of this run that is not old: one
        // it took for something else (a `stats` stream, the load check). Nothing is asked of the agent here.
        let holds = matches!(phase, ContainerPhase::Running | ContainerPhase::Dozing);
        let memory_bytes = sampled
            .filter(|(_, at)| holds && at.elapsed() <= SAMPLE_KEPT)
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
            hostname: None,
            created_ms: record.created_ms,
            started_ms: record.started_ms,
            request: record.request.clone(),
            sleep: record.sleep,
            slept_at_ms: record.slept_ms.filter(|_| record.asleep),
            last_memory_bytes: record.last_memory_bytes,
            wakes: record.wakes,
            memory_bytes,
            last_wake: record.last_wake.as_ref().map(WakeRecord::view),
            // Not said yet (sdk-v0.4.0 has the fields; a client shows the rule in their absence).
            idle_since_ms: None,
            connections: None,
            waking_for: None,
            stopped_by: None,
        }
    }

    /// A container's log.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn log(&self, id: &str) -> std::io::Result<std::sync::Arc<crate::logs::ContainerLog<F>>> {
        self.logs.of(id)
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
    pub fn stats(&self, id: &str) -> Option<ContainerStats> {
        self.stats_all()?.into_iter().find(|s| s.container == id)
    }

    /// What every running container uses, asked of the agent in one request; `None` while the VM sleeps (nothing
    /// is woken, and nothing is asked). Asking is not a use: it moves no idle clock.
    #[must_use]
    pub fn stats_all(&self) -> Option<Vec<ContainerStats>> {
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

    /// `disk.usage`, from what the engine holds: nothing is walked and the VM is not asked.
    #[must_use]
    pub fn disk(&self) -> DiskView {
        let logs_bytes = self.logs.bytes();
        let inner = self.lock();
        let mut seen = std::collections::BTreeSet::new();
        let mut images_bytes = 0u64;
        for layer in inner.store.images.iter().flat_map(|i| i.layers.iter()) {
            if seen.insert(layer.chain.as_str()) {
                images_bytes += layer.blob_bytes + layer.image_bytes;
            }
        }
        let used: std::collections::BTreeSet<_> = inner
            .store
            .containers
            .values()
            .map(|c| &c.image_digest)
            .collect();
        // What removing every unused image would give back: the layers no used image shares, each counted once
        // (images share layers; a classic build keeps an image per step).
        let kept: std::collections::BTreeSet<&str> = inner
            .store
            .images
            .iter()
            .filter(|i| used.contains(&i.digest))
            .flat_map(|i| i.layers.iter().map(|l| l.chain.as_str()))
            .collect();
        let mut counted = std::collections::BTreeSet::new();
        let reclaimable_bytes = inner
            .store
            .images
            .iter()
            .filter(|i| !used.contains(&i.digest))
            .flat_map(|i| i.layers.iter())
            .filter(|l| !kept.contains(l.chain.as_str()) && counted.insert(l.chain.as_str()))
            .map(|l| l.blob_bytes + l.image_bytes)
            .sum();
        DiskView {
            images_bytes,
            containers_bytes: inner.containers_bytes,
            volumes_bytes: inner.volumes_bytes,
            build_cache_bytes: 0,
            logs_bytes,
            reclaimable_bytes,
        }
    }
}
