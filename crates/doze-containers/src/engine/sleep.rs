//! A container that sleeps while nothing uses it (PLAN 4.2): frozen for a short while once idle, then stopped,
//! and started again by the next use. To Docker clients it is running throughout (decision D11).

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_policy::{SECOND, Service, ServiceAction, ServiceConfig, SleepRule};
use doze_containers_proto::Fault;
use doze_containers_proto::control::Sleep;
use doze_containers_proto::guest::{Answer, Op};
use doze_fs::fs::Fs;

use super::{Engine, host};
use crate::state::{ContainerRecord, Phase};
use crate::util::now_ms;

impl<F: Fs> Engine<F> {
    /// A container started: if it has a sleep rule, its idle clock starts. One with the default rule never
    /// sleeps (an ad-hoc container is never taken away from under its user).
    pub(crate) fn begin_service(self: &Arc<Self>, id: &str) {
        let mut inner = self.lock();
        let Some(Sleep::After(secs)) = inner.store.containers.get(id).map(|c| c.sleep) else {
            return;
        };
        let idle = u64::from(secs) * SECOND;
        let config = ServiceConfig {
            sleep: SleepRule::After(idle),
            hot_hold: idle.min(30 * SECOND),
            feedback_after: SECOND,
        };
        let runtime = inner.runtime.entry(id.to_owned()).or_default();
        let mut service = Service::new(config);
        let _ = service.activity(now_ms());
        let _ = service.started(now_ms());
        runtime.service = Some(service);
        runtime.frozen = false;
        drop(inner);
        self.schedule_service(id);
    }

    fn schedule_service(self: &Arc<Self>, id: &str) {
        let deadline = self
            .lock()
            .runtime
            .get(id)
            .and_then(|r| r.service.as_ref())
            .and_then(Service::deadline);
        let Some(at) = deadline else {
            return;
        };
        let engine = Arc::clone(self);
        let id = id.to_owned();
        let wait = Duration::from_millis(at.saturating_sub(now_ms()) + 1);
        self.timers.after(wait, move || engine.service_tick(&id));
    }

    fn service_tick(self: &Arc<Self>, id: &str) {
        let lock = self.container_lock(id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (action, agent) = {
            let mut inner = self.lock();
            // In use right now (a connection being carried, an exec running): that is activity, whatever the clock says.
            let exec = inner.execs.values().any(|e| e.container == id && e.running);
            let used = inner.runtime.get_mut(id).filter(|r| r.carrying > 0 || exec);
            if let Some(service) = used.and_then(|r| r.service.as_mut()) {
                // Not a tick at all: a rule of "after 0 s" would otherwise send it to sleep under the connection.
                let _ = service.activity(now_ms());
                drop(inner);
                let engine = Arc::clone(self);
                let id = id.to_owned();
                self.timers
                    .after(Duration::from_millis(500), move || engine.service_tick(&id));
                return;
            }
            let action = inner
                .runtime
                .get_mut(id)
                .and_then(|r| r.service.as_mut())
                .and_then(|s| s.tick(now_ms()));
            (action, inner.agent.clone())
        };
        let Some(agent) = agent else {
            return;
        };
        match action {
            Some(ServiceAction::Freeze) => {
                let frozen = agent
                    .call(Op::Freeze {
                        container: id.to_owned(),
                    })
                    .is_ok();
                if let Some(runtime) = self.lock().runtime.get_mut(id) {
                    runtime.frozen = frozen;
                }
                self.schedule_service(id);
            }
            Some(ServiceAction::Stop) => {
                let _ = self.put_to_sleep(id, &agent);
            }
            _ => self.schedule_service(id),
        }
    }

    /// Stops a container for being idle: it is marked asleep first, so its exit is not an exit to anyone.
    fn put_to_sleep(
        self: &Arc<Self>,
        id: &str,
        agent: &Arc<dyn crate::agent::Agent>,
    ) -> Result<(), Fault> {
        let mut record = self.inspect(id)?;
        if record.phase != Phase::Running || record.asleep {
            return Ok(());
        }
        // What it holds now is what sleeping it gives back (`doze top`'s saving line): one `stats` of the agent,
        // taken before the process is asked to end.
        if let Ok(Answer::Stats(all)) = agent.call(Op::Stats) {
            record.last_memory_bytes = all
                .iter()
                .find(|s| s.container == id)
                .map(|s| s.memory_bytes)
                .or(record.last_memory_bytes);
        }
        record.asleep = true;
        record.slept_ms = Some(now_ms());
        {
            let mut inner = self.lock();
            record.bound = inner
                .runtime
                .get(id)
                .map(|r| r.bound.clone())
                .unwrap_or_default();
            inner
                .store
                .put_container(record.clone(), true)
                .map_err(host)?;
            if let Some(runtime) = inner.runtime.get_mut(id) {
                runtime.frozen = false;
            }
            self.emit_container(&mut inner, &record, "sleep");
        }
        let _ = agent.call(Op::Thaw {
            container: id.to_owned(),
        });
        agent.call(Op::Signal {
            container: id.to_owned(),
            signal: 15,
            all: false,
        })?;
        let gone =
            |inner: &super::Inner<F>| inner.runtime.get(id).is_none_or(|r| r.ticket.is_none());
        if !self.wait_for(Duration::from_secs(10), gone) {
            agent.call(Op::Signal {
                container: id.to_owned(),
                signal: 9,
                all: true,
            })?;
            let _ = self.wait_for(Duration::from_secs(10), gone);
        }
        Ok(())
    }

    /// A use of a running container has ended: its idle clock starts from now.
    pub(crate) fn touch_service(self: &Arc<Self>, id: &str) {
        if let Some(service) = self
            .lock()
            .runtime
            .get_mut(id)
            .and_then(|r| r.service.as_mut())
        {
            let _ = service.activity(now_ms());
        }
        self.schedule_service(id);
    }

    /// Waits on the engine's condition for at most `patience`; says whether `done` came true.
    pub(crate) fn wait_for(
        &self,
        patience: Duration,
        done: impl Fn(&super::Inner<F>) -> bool,
    ) -> bool {
        let inner = self.lock();
        let (inner, _) = self
            .changed
            .wait_timeout_while(inner, patience, |i| !done(i))
            .unwrap_or_else(PoisonError::into_inner);
        done(&inner)
    }

    /// A use of a container: one that sleeps is started, one that is frozen by the policy is thawed, and the
    /// idle clock starts again. Called by everything a client does to a container that needs it running.
    ///
    /// # Errors
    /// What starting it refuses.
    pub fn rouse(self: &Arc<Self>, id: &str) -> Result<(), Fault> {
        let (asleep, frozen, agent) = {
            let mut inner = self.lock();
            let asleep = inner.store.containers.get(id).is_some_and(|c| c.asleep);
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return if asleep {
                    drop(inner);
                    self.wake_sleeper(id)
                } else {
                    Ok(())
                };
            };
            if let Some(service) = runtime.service.as_mut() {
                let _ = service.activity(now_ms());
                let _ = service.started(now_ms());
            }
            (
                asleep,
                std::mem::take(&mut runtime.frozen),
                inner.agent.clone(),
            )
        };
        if asleep {
            return self.wake_sleeper(id);
        }
        if let (true, Some(agent)) = (frozen, agent) {
            agent.call(Op::Thaw {
                container: id.to_owned(),
            })?;
        }
        self.schedule_service(id);
        Ok(())
    }

    fn wake_sleeper(self: &Arc<Self>, id: &str) -> Result<(), Fault> {
        let lock = self.container_lock(id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.inspect(id)?.asleep {
            return Ok(());
        }
        let mut record = self.start_locked(id, true)?;
        record.wakes = record.wakes.saturating_add(1);
        record.slept_ms = None;
        let mut inner = self.lock();
        // Not flushed: a count for a person (`doze top`), and the start just wrote the record.
        if let Some(stored) = inner.store.containers.get(id).cloned() {
            let counted = ContainerRecord {
                wakes: record.wakes,
                slept_ms: None,
                ..stored
            };
            inner.store.put_container(counted, false).map_err(host)?;
        }
        self.emit_container(&mut inner, &record, "wake");
        Ok(())
    }

    /// `stop` of a container that sleeps: nothing runs, so it only has to be called stopped.
    pub(crate) fn stop_sleeper(
        &self,
        mut record: ContainerRecord,
    ) -> Result<ContainerRecord, Fault> {
        self.close_ports(&record.id);
        record.asleep = false;
        record.slept_ms = None;
        record.phase = Phase::Exited;
        record.user_stopped = true;
        record.exit_code = Some(0);
        record.finished_ms = Some(now_ms());
        let mut inner = self.lock();
        inner
            .store
            .put_container(record.clone(), true)
            .map_err(host)?;
        self.emit_container(&mut inner, &record, "die");
        self.emit_container(&mut inner, &record, "stop");
        Ok(record)
    }

    /// Whether the daemon may exit now: nobody is connected, nothing is in flight, nothing holds the VM, and it
    /// has been so for the configured time. A warm VM does not keep the daemon: [`Engine::hand_over`] leaves it
    /// its deadline.
    #[must_use]
    pub fn may_exit(&self) -> bool {
        let Some(idle) = self.config.idle_exit_ms else {
            return false;
        };
        let inner = self.lock();
        let sleepers = inner
            .runtime
            .values()
            .any(|r| r.service.is_some() && r.ticket.is_some());
        inner.busy == 0
            && inner.vm.holds() == 0
            && !sleepers
            && inner.listeners.is_empty()
            && now_ms().saturating_sub(inner.last_use_ms) >= idle
    }

    /// Whether a client is connected or something is in flight or running right now.
    #[must_use]
    pub fn in_use(&self) -> bool {
        let inner = self.lock();
        inner.busy > 0 || inner.vm.holds() > 0
    }
}
