//! An engine that was away, or a VM that is new: the stored state and what the agent holds are made to agree.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use doze_containers_proto::guest::{Answer, ContainerState, Listing, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::vm::LOST;
use super::{Engine, fault, host};
use crate::agent::Agent;
use crate::config::Config;
use crate::state::{ContainerRecord, Phase, Store};
use crate::util::now_ms;
use doze_guest::agent::OWN_STOP;

/// A run this daemon took over: what watches it begins with it (`Engine::watch_taken`).
pub(super) struct Taken {
    id: String,
    generation: u64,
    health: Option<doze_runspec::HealthConfig>,
}

impl<F: Fs> Engine<F> {
    /// Begins what watches the runs that were taken over: their readiness, health checks, sleep rules and samples. Once
    /// the engine holds its agent and not before: the first probe is due at once, and one made without an agent finds
    /// nothing and sets no other, which left a container "starting" for good. A run that ended since is left alone.
    pub(super) fn watch_taken(self: &Arc<Self>, taken: Vec<Taken>) {
        for run in taken {
            let lives = self
                .lock()
                .runtime
                .get(&run.id)
                .is_some_and(|r| r.generation == run.generation && r.ticket.is_some());
            if lives {
                self.begin_watching(&run.id, run.generation, run.health);
            }
        }
    }

    /// Brings the stored state and what the agent holds into agreement: what an engine that was away must do
    /// (`list`), and what a fresh VM implies (nothing runs). Answers the runs it took over, which nothing watches yet.
    pub(super) fn reconcile(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        existed: bool,
    ) -> Result<Vec<Taken>, Fault> {
        let listed = match agent.call(Op::List)? {
            Answer::Listed(listed) => listed,
            other => {
                return Err(fault(
                    ErrorCode::Protocol,
                    format!("`list` answered {other:?}"),
                ));
            }
        };
        self.note_without_record(&listed)?;
        let (mut running, mut taken) = (Vec::new(), Vec::new());
        for listing in &listed {
            if !self
                .lock()
                .store
                .containers
                .contains_key(&listing.container)
            {
                self.end_unknown(agent, listing);
                continue;
            }
            self.lock().held.insert(listing.container.clone());
            if self.adopt(agent, listing, &mut taken) {
                running.push(listing.container.clone());
            }
        }
        let stale: Vec<String> = {
            let inner = self.lock();
            let alive = |c: &&ContainerRecord| {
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
        Ok(taken)
    }

    /// The first look at what a guest holds after an open with no container's record at all. A container removed while
    /// nobody was connected has no record either, but it is one, and the engine that removed it knew of others or of
    /// none; this engine cannot tell. So all that the guest holds is noted as lost, and kept: a layer too many is said
    /// and can be removed, one too few cannot be brought back.
    fn note_without_record(&self, listed: &[Listing]) -> Result<(), Fault> {
        let noted = {
            let mut inner = self.lock();
            let store = &mut inner.store;
            let lost: Vec<String> = listed
                .iter()
                .filter(|_| store.no_records)
                .map(|l| l.container.clone())
                .filter(|id| is_id(id) && store.lost(id))
                .collect();
            if !lost.is_empty() {
                store.records_lost(&lost).map_err(host)?;
            }
            store.records_settled().map_err(host)?;
            !lost.is_empty()
        };
        if noted {
            self.say_damaged();
        }
        Ok(())
    }

    /// A container the agent holds and this engine has no record of.
    fn end_unknown(&self, agent: &Arc<dyn Agent>, listing: &Listing) {
        let container = listing.container.clone();
        // One whose record is set aside: asked to end by its own stop signal, which only the agent still knows. The
        // agent kills it once it has had its own time to stop, the engine does not. Its files stay, and until it has ended
        // nothing starts on its data (`aside.rs`).
        if self.set_aside(&container) {
            if listing.state == ContainerState::Paused {
                let _ = agent.call(Op::Thaw {
                    container: container.clone(),
                });
            }
            let ask = |signal| {
                agent.call(Op::Signal {
                    container: container.clone(),
                    signal,
                    all: false,
                })
            };
            // An agent from before that has its kernel refuse the number.
            if ask(OWN_STOP).is_err() {
                let _ = ask(15);
            }
            return;
        }
        // Removed while nobody was connected.
        let _ = agent.call(Op::Signal {
            container: container.clone(),
            signal: 9,
            all: true,
        });
        let _ = agent.call(Op::Release {
            container,
            volumes: Vec::new(),
        });
    }

    /// Whether this container's record did not read, and was set aside.
    fn set_aside(&self, container: &str) -> bool {
        let aside = &self.lock().store.aside;
        aside.iter().any(|a| a.id == container)
    }

    /// On a Linux host the agent's data directory is on this machine: a writable layer there whose container
    /// this engine has no record of is released. That is what an agent killed while it released a removed
    /// container leaves (on a host the release runs on a thread of its own after the answer, and the record goes
    /// with the answer), and what a container killed half made leaves. Once per new agent; the agent removes the
    /// directory as it does for any container it does not hold.
    fn release_strays(&self, agent: &Arc<dyn Agent>) {
        let strays: Vec<String> = {
            let inner = self.lock();
            with_files(&self.config)
                .into_iter()
                .filter(|name| !inner.store.containers.contains_key(name))
                .filter(|name| inner.store.aside.iter().all(|a| a.id != *name))
                .collect()
        };
        for container in strays {
            let _ = agent.call(Op::Release {
                container,
                volumes: Vec::new(),
            });
        }
    }

    /// The health check a container's image and request give it, as a start would work it out.
    pub(super) fn health_config(
        &self,
        record: &ContainerRecord,
    ) -> Option<doze_runspec::HealthConfig> {
        let image = self
            .lock()
            .store
            .images
            .iter()
            .find(|i| i.digest == record.image_digest)
            .cloned()?;
        let request = self.request_to_run(record);
        let plan = self.plan_for(&record.id, &image, &request).ok()?;
        plan.process.health
    }

    /// Whether an adopted container is paused: only if the agent holds it frozen and its user paused it. One the
    /// agent holds frozen that its record calls running was frozen by the sleep policy of the daemon before;
    /// that policy's clock is gone with it, so it is thawed and its idle time starts again. If the thaw is
    /// refused it reads paused, which is what it is.
    fn adopted_paused(agent: &Arc<dyn Agent>, listing: &Listing, was: Phase) -> bool {
        if listing.state != ContainerState::Paused {
            return false;
        }
        if was == Phase::Paused {
            return true;
        }
        let thaw = Op::Thaw {
            container: listing.container.clone(),
        };
        agent.call(thaw).is_err()
    }

    /// Takes up a container the agent says is running: its stream is connected again and it holds the VM. Its health
    /// check, sleep rule and readiness begin again as after a start, by what is added to `taken`. Whether it runs.
    fn adopt(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        listing: &Listing,
        taken: &mut Vec<Taken>,
    ) -> bool {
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
        let known = {
            let inner = self.lock();
            let already = inner.runtime.get(&id).is_some_and(|r| r.ticket.is_some());
            inner.store.containers.get(&id).map(|c| (c.phase, already))
        };
        let Some((was, already)) = known else {
            return false;
        };
        if already {
            return true;
        }
        let paused = Self::adopted_paused(agent, listing, was);
        let mut inner = self.lock();
        let Some(mut record) = inner.store.containers.get(&id).cloned() else {
            return false;
        };
        record.phase = if paused {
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
        super::written(
            inner.store.put_container(record.clone(), false),
            "an adopted container's record",
        );
        let runtime = inner.runtime.entry(id.clone()).or_default();
        runtime.generation += 1;
        runtime.ticket = Some(first.stdio.clone());
        runtime.pid = first.pid;
        runtime.started = Some(Instant::now());
        let generation = runtime.generation;
        Self::expect_output(&mut inner, &id);
        let _ = inner.vm.hold(now_ms());
        drop(inner);
        let request = self.as_binds(&record.request);
        self.note_bound(&id, &request);
        self.spawn_pump(agent, &id, &first.stdio, tty);
        let health = self.health_config(&record);
        let ready = self.ready_adopted(&**agent, &record, health.as_ref());
        if let Some(runtime) = self.lock().runtime.get_mut(&id) {
            runtime.ready = ready;
        }
        taken.push(Taken {
            id,
            generation,
            health,
        });
        true
    }
}

/// The containers with a writable layer on this machine (a Linux host's), by id.
fn with_files(config: &Config) -> Vec<String> {
    let entries = std::fs::read_dir(config.data.join("host").join("containers"));
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_id(name))
        .collect()
}

fn is_id(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// At the open: whether the containers' records were lost, and the data's format for what is kept because of it.
///
/// # Errors
/// The disk refuses.
pub(super) fn look_for_lost_records<F: Fs>(
    config: &Config,
    store: &mut Store<F>,
    guest_runs: bool,
) -> io::Result<()> {
    keep_what_lost_its_record(config, store)?;
    if store.no_records && guest_runs {
        store.doubt_records()?;
    }
    crate::dataformat::fit(store.fs(), &config.data, store.not_for_older()?)
        .map_err(io::Error::other)
}

/// At the open, on a Linux host: files of containers, and not one record. The records are lost (a state directory put
/// aside, a disk that was not mounted), and to the next agent every folder would be a stray to remove. They are noted, so
/// that they are kept from now on, whatever is created since.
///
/// # Errors
/// The disk refuses.
fn keep_what_lost_its_record<F: Fs>(config: &Config, store: &mut Store<F>) -> io::Result<()> {
    if !config.hosted || !store.no_records {
        return Ok(());
    }
    let mut lost = with_files(config);
    lost.retain(|id| store.lost(id));
    if lost.is_empty() {
        return Ok(());
    }
    store.records_lost(&lost)
}
