//! The engine's own operations on the VM: `engine.wake`, `engine.stop`, `engine.status`, and the resume at
//! daemon start.

use std::sync::Arc;

use doze_containers_policy::VmState;
use doze_containers_proto::control::{EngineView, VmPhase};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::LOST;
use crate::engine::needs::Need;
use crate::engine::{Engine, fault};
use crate::state::{Phase, WakeRecord};

/// Why the VM slept when a client stopped it: `asked by cli`.
fn asked() -> String {
    format!(
        "asked by {}",
        crate::asker::client().as_deref().unwrap_or("the engine")
    )
}

impl<F: Fs> Engine<F> {
    /// `engine.wake`: the VM is started now.
    ///
    /// # Errors
    /// `wake-failed`.
    pub fn wake(self: &Arc<Self>) -> Result<EngineView, Fault> {
        self.because("control: engine.wake");
        self.agent()?;
        Ok(self.engine_view())
    }

    /// `engine.stop {force, exit}`: refused with `conflict`, naming them, while containers run or a build does, unless
    /// `force`; then as [`Engine::stop_engine`]. The engine's own builder, waiting for the next build, holds nothing
    /// back: it is stopped as it would have been a moment later. With `exit` the daemon is asked to exit once the VM is stopped
    /// ([`Engine::exit_asked`]).
    ///
    /// # Errors
    /// `conflict` for running containers without `force`; else as [`Engine::stop_engine`].
    pub fn engine_stop(self: &Arc<Self>, force: bool, exit: bool) -> Result<EngineView, Fault> {
        if !force {
            self.may_stop()?;
            self.builder_stop_idle();
        }
        let view = self.stop_engine()?;
        if exit {
            let mut inner = self.lock();
            inner.exit_asked = true;
            if let Some(wake) = &inner.exit_waker {
                wake();
            }
        }
        Ok(view)
    }

    /// Refuses while stopping the engine would cut something short: containers that run, or a build.
    fn may_stop(&self) -> Result<(), Fault> {
        let mut running: Vec<String> = {
            let inner = self.lock();
            let up = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused)
                    && !c.asleep
                    && !crate::build::kit::is_managed(&c.request.labels)
            };
            let names = inner.store.containers.values().filter(up);
            names.map(|c| c.name.clone()).collect()
        };
        running.sort();
        let (message, hint) = if !running.is_empty() {
            let one = running.len() == 1;
            let message = format!(
                "{} container{} running ({}): stopping the engine would stop {}",
                running.len(),
                if one { " is" } else { "s are" },
                running.join(", "),
                if one { "it" } else { "them" },
            );
            (message, "stop them first, or force it")
        } else if self.builder_builds() {
            let message = "a build is running: stopping the engine would end it".to_owned();
            (message, "wait until it is done, or force it")
        } else {
            return Ok(());
        };
        let mut refusal = fault(ErrorCode::Conflict, message);
        refusal.hint = Some(hint.into());
        Err(refusal)
    }

    /// Called when `engine.stop` with `exit` is done: it wakes the daemon's main thread, which sleeps until then.
    pub fn set_exit_waker(&self, wake: Box<dyn Fn() + Send>) {
        self.lock().exit_waker = Some(wake);
    }

    /// Whether `engine.stop` with `exit` was done: the daemon then exits without waiting for its idle time.
    #[must_use]
    pub fn exit_asked(&self) -> bool {
        self.lock().exit_asked
    }

    /// Every container is stopped, then the VM (`engine.stop` with `force`).
    ///
    /// # Errors
    /// A container that would not stop, or a VM that would not.
    pub fn stop_engine(self: &Arc<Self>) -> Result<EngineView, Fault> {
        // From here no use that came before wakes anything.
        self.lock().stops += 1;
        // A VM the last daemon left running (it exited idle and left the VM its warm window) is this one's to
        // stop: taken over first, so its containers are stopped and the guest shut down as usual. Before, a
        // daemon started just for `dzc-test engine stop` had not taken it over yet and stopped nothing.
        let adopted = self.take_over_vm();
        if !adopted && self.vmm.running() {
            // Its agent could not be reached: the helper is stopped anyway (and killed if it will not go).
            self.stop_vm(asked())?;
        }
        self.wakes_end();
        let running: Vec<String> = {
            let inner = self.lock();
            let up = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused) && !c.asleep
            };
            inner
                .store
                .containers
                .values()
                .filter(up)
                .map(|c| c.id.clone())
                .collect()
        };
        for id in running {
            match self.stop_by(&id, None, crate::asker::client()) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
        }
        self.sleeps_end()?;
        self.execs_end();
        let stopped = self.stop_idle_vm(asked())?;
        if !stopped && self.lock().vm.state() == VmState::Up {
            return Err(fault(
                ErrorCode::Conflict,
                "the VM is still in use and was not stopped",
            ));
        }
        Ok(self.engine_view())
    }

    /// Waits for every container that is going to sleep: on the record it is asleep, and its process still has its own
    /// time to end, and the VM is held for it until it has. Whoever puts it to sleep holds its lock until then, and kills
    /// it when its time is over.
    fn sleeps_end(self: &Arc<Self>) -> Result<(), Fault> {
        let ending: Vec<String> = {
            let inner = self.lock();
            let asleep = inner.store.containers.values().filter(|c| c.asleep);
            let held = |id: &String| inner.runtime.get(id).is_some_and(|r| r.ticket.is_some());
            asleep.map(|c| c.id.clone()).filter(held).collect()
        };
        for id in ending {
            let lock = self.container_lock(&id);
            let _one = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let record = self.lock().store.containers.get(&id).cloned();
            let agent = self.lock().agent.clone();
            // Its ending failed, or was never seen through (the daemon before this one's): it is ended here.
            if let (Some(record), Some(agent)) = (record.filter(|r| r.asleep), agent) {
                self.end_sleeper(&agent, &record)?;
            }
        }
        Ok(())
    }

    /// The execs of containers that run no more are over, delivered or not: one whose output nobody reads holds the VM
    /// until its client leaves.
    fn execs_end(&self) {
        let mut inner = self.lock();
        let up = |c: &crate::state::ContainerRecord| {
            matches!(c.phase, Phase::Running | Phase::Paused) && !c.asleep
        };
        let containers = inner.store.containers.values();
        let up: Vec<String> = containers.filter(|c| up(c)).map(|c| c.id.clone()).collect();
        self.execs_over(&mut inner, crate::engine::exec::KILLED, |of| {
            !up.iter().any(|id| id == of)
        });
    }

    /// The VM's footprint in bytes while it is awake (the VM's helper is asked); `None` while it is not.
    #[must_use]
    pub fn footprint(&self) -> Option<u64> {
        self.lock().agent.as_ref()?;
        self.vmm.status().map(|s| s.footprint_bytes)
    }

    /// `engine.status`, from what the engine holds; the VM is not asked anything but its footprint, and only
    /// when it is awake.
    #[must_use]
    pub fn engine_view(&self) -> EngineView {
        let (vm, step, problem, running, sleeps_at_ms, awake) = {
            let inner = self.lock();
            let vm = match inner.vm.state() {
                VmState::Stopped if inner.vm.failed() => VmPhase::Failed,
                VmState::Stopped => VmPhase::Asleep,
                VmState::Starting => VmPhase::Waking,
                VmState::Up => VmPhase::Awake,
                VmState::Stopping => VmPhase::Stopping,
            };
            let running = inner.running();
            (
                vm,
                inner.step.clone(),
                inner.problem.clone(),
                running,
                inner.vm.deadline(),
                inner.agent.is_some(),
            )
        };
        let (calibration, last_reclaim, since_ms, needs_you) = {
            let inner = self.lock();
            (
                inner.calibration.clone(),
                inner.last_reclaim,
                inner.vm_since_ms,
                inner.needs.iter().map(Need::view).collect(),
            )
        };
        let (warm_secs, slept_because) = {
            let inner = self.lock();
            (super::warm::secs_of(&inner.vm), inner.slept_because.clone())
        };
        let footprint_bytes = if awake {
            self.vmm.status().map_or(0, |s| s.footprint_bytes)
        } else {
            0
        };
        EngineView {
            vm,
            step,
            problem,
            footprint_bytes,
            running: u32::try_from(running).unwrap_or(u32::MAX),
            sleeps_at_ms,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            wakes_in_ms: calibration.wakes_in_ms(),
            warm_bytes: calibration.warm_bytes,
            last_reclaim,
            since_ms,
            last_wake: calibration.last_wake.as_ref().map(WakeRecord::view),
            needs_you,
            daemon_bytes: self.daemon_bytes(),
            connect_wakes_in_ms: calibration.connect_wakes_in_ms(),
            warm_secs,
            slept_because: slept_because.filter(|_| vm == VmPhase::Asleep),
            seq: None,
        }
    }

    /// At daemon start: if a VM is still running from a daemon before, take it up (which reconciles); if none
    /// is, nothing that the state says runs does, and restart policies say what starts with the engine.
    ///
    /// Then the engine's start is told: an `engine` event once what it took up is told, so that a client or a stack's
    /// daemon following from an earlier event number knows to read everything again (what a daemon before this
    /// one said may have changed with it: containers it ran and this one found gone are exited).
    pub fn resume(self: &Arc<Self>) {
        self.resume_state();
        self.mark_resumed();
        {
            let mut inner = self.lock();
            self.emit(&mut inner, crate::state::What::Engine, None);
        }
        self.builder_adopt();
    }

    fn resume_state(self: &Arc<Self>) {
        // Sleeping containers are running to their clients: their published ports are listened on again and
        // their names claimed (one that publishes no port has its name all the same), and a connection wakes them. A `--rm` container whose daemon died before it could be removed is removed.
        let (sleepers, finished): (Vec<_>, Vec<_>) = {
            let inner = self.lock();
            let all = inner.store.containers.values();
            let sleepers = all.clone().filter(|c| c.asleep).cloned().collect();
            (
                sleepers,
                all.filter(|c| c.auto_remove && c.phase == Phase::Exited)
                    .map(|c| c.id.clone())
                    .collect(),
            )
        };
        for record in sleepers {
            self.lock()
                .runtime
                .entry(record.id.clone())
                .or_default()
                .bound
                .clone_from(&record.bound);
            let _ = self.open_ports(&record.id, &record.name, &record.bound);
        }
        for id in finished {
            let _ = self.remove(&id, true, true);
        }
        if self.take_over_vm() {
            return;
        }
        {
            let mut inner = self.lock();
            self.net_reset(&mut inner);
        }
        let stale: Vec<String> = {
            let inner = self.lock();
            let alive = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused) && !c.asleep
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
            self.exited(&id, None, LOST, false);
        }
    }
}
