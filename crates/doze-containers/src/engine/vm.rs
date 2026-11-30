//! The VM's life: woken by the first need, kept for the warm window, found again by a daemon that comes back.

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use doze_containers_policy::{VmAction, VmState, WarmWindow};
use doze_containers_proto::control::{EngineView, VmPhase};
use doze_containers_proto::guest::{Event, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::{Engine, fault};
use crate::agent::{Agent, AgentEvent};
use crate::state::{Phase, What};
use crate::util::{now_ms, now_nanos};

/// The exit code of a container whose VM went away under it, as Docker reports one its daemon lost.
pub(crate) const LOST: i32 = 255;

impl<F: Fs> Engine<F> {
    /// The agent, waking the VM if it sleeps. Nothing here retries: a failed wake is reported, recorded as the
    /// engine's problem, and the next request tries again.
    ///
    /// # Errors
    /// `wake-failed` with the reason.
    pub fn agent(self: &Arc<Self>) -> Result<Arc<dyn Agent>, Fault> {
        if let Some(agent) = self.lock().agent.clone() {
            return Ok(agent);
        }
        let _one = self
            .waking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(agent) = self.lock().agent.clone() {
            return Ok(agent);
        }
        {
            let mut inner = self.lock();
            let _ = inner.vm.touch(now_ms());
            inner.step = Some("boot".into());
            inner.problem = None;
            self.emit(&mut inner, What::Engine, None);
        }
        let began = Instant::now();
        let booted = self.boot();
        let mut inner = self.lock();
        inner.step = None;
        match &booted {
            Ok(agent) => {
                let _ = inner.vm.started(now_ms());
                inner.agent = Some(Arc::clone(agent));
                self.woke(&mut inner, began);
                if self.config.reclaim_idle_ms.is_some() {
                    self.load_check();
                }
                self.start_balloon(&mut inner);
                if let Some(every) = self.config.heartbeat_ms {
                    self.heartbeat(every, &mut inner);
                }
            }
            Err(why) => {
                inner.vm.start_failed();
                inner.problem = Some(why.clone());
            }
        }
        self.emit(&mut inner, What::Engine, None);
        drop(inner);
        self.schedule_vm_tick();
        booted
    }

    /// A wake has ended well: it is announced with its cause, its length and its stages, and it joins the
    /// machine's own record of what a wake costs here.
    fn woke(self: &Arc<Self>, inner: &mut super::Inner<F>, began: Instant) {
        let took_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let marks = {
            let mut stages = self
                .stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let marks = stages.clone();
            // A wake no start waits on (`dzc engine wake`, a `docker images`) ends here: a start that comes later
            // is not a stage of it, and the time between would read as a wait on DHCP.
            if inner.starting == 0 {
                stages.clear();
            }
            marks
        };
        let stages: Vec<(String, u64)> = marks
            .windows(2)
            .filter_map(|pair| match pair {
                [(_, before), (name, at)] => Some((
                    (*name).to_owned(),
                    u64::try_from(at.duration_since(*before).as_millis()).unwrap_or(0),
                )),
                _ => None,
            })
            .collect();
        let cause = inner
            .wake_cause
            .take()
            .unwrap_or_else(|| "a request".to_owned());
        inner.calibration.wake_ms.push(took_ms);
        let extra = inner.calibration.wake_ms.len().saturating_sub(20);
        inner.calibration.wake_ms.drain(..extra);
        self.save_calibration(inner);
        let mut attributes: std::collections::BTreeMap<String, String> = [
            ("cause".to_owned(), cause.clone()),
            ("tookMs".to_owned(), took_ms.to_string()),
            ("name".to_owned(), "doze-containers".to_owned()),
        ]
        .into();
        attributes.insert(
            "stages".to_owned(),
            stages
                .iter()
                .map(|(n, ms)| format!("{n}: {ms} ms"))
                .collect::<Vec<_>>()
                .join("; "),
        );
        let docker = crate::state::DockerEvent {
            kind: "daemon".into(),
            action: "wake".into(),
            id: "doze-containers".into(),
            attributes,
        };
        self.emit(
            inner,
            What::Wake {
                cause,
                took_ms,
                stages,
            },
            Some(docker),
        );
        // The warm footprint is sampled a little later, when the boot's own allocations have settled.
        let engine = Arc::clone(self);
        self.timers.after(Duration::from_secs(3), move || {
            let idle = engine.lock().vm.holds() == 0;
            if let (true, Some(status)) = (idle, engine.vmm.status()) {
                let mut inner = engine.lock();
                inner.calibration.warm_bytes = Some(status.footprint_bytes);
                engine.save_calibration(&inner);
            }
        });
    }

    pub(crate) fn save_calibration(&self, inner: &super::Inner<F>) {
        if let Ok(bytes) = serde_json::to_vec(&inner.calibration) {
            // Not flushed: a measurement, and this runs under the engine's lock at every wake (a flush is 8 ms).
            let _ = crate::state::write_soft(
                &self.fs,
                &self.config.state().join("calibration.json"),
                &bytes,
            );
        }
    }

    fn boot(self: &Arc<Self>) -> Result<Arc<dyn Agent>, Fault> {
        *self
            .stages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vec![("begin", Instant::now())];
        let existed = self.vmm.ensure()?;
        self.stage("helper started, sockets bound");
        self.lock().step = Some("agent".into());
        let (tx, rx) = channel();
        let agent = self.vmm.connect(tx)?;
        let engine = Arc::clone(self);
        std::thread::Builder::new()
            .name("agent-events".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                for event in rx {
                    engine.agent_event(event);
                }
            })
            .map_err(|e| fault(ErrorCode::Host, e.to_string()))?;
        self.stage("kernel booted, agent ready");
        self.set_clock(&agent)?;
        // The paths at which this engine's API is found on the Mac, and Docker's own: a container that binds one
        // of them gets a socket of the agent's whose connections come here.
        let sockets = [self.config.docker_socket(), self.config.control_socket()]
            .iter()
            .map(|p| p.display().to_string())
            .chain(["/var/run/docker.sock".to_owned()])
            .collect();
        let _ = agent.call(Op::EngineSockets { paths: sockets });
        if existed {
            self.vmm.set_deadline(None);
        }
        self.lock().step = Some("mounts".into());
        if existed {
            // Before the reconcile, which may end containers and so change names and rules.
            self.net_adopt_networks(&agent);
        } else {
            let mut inner = self.lock();
            self.net_reset(&mut inner);
            // A new VM's bind device shows nothing.
            inner.shares.clear();
        }
        self.reconcile(&agent, existed)?;
        if existed {
            self.net_adopt(&agent);
        }
        self.stage("clock set, agent's list reconciled");
        Ok(agent)
    }

    /// The guest has no clock of its own, and a suspended VM's clock stops: set after every wake of the VM, and
    /// again before a start when it was last set long enough ago for the host to have slept in between.
    pub(crate) fn set_clock(&self, agent: &Arc<dyn Agent>) -> Result<(), Fault> {
        let unix_nanos = u64::try_from(now_nanos()).unwrap_or(u64::MAX);
        agent.call(Op::SetClock { unix_nanos })?;
        self.lock().clock_set = Some(Instant::now());
        Ok(())
    }

    pub(crate) fn refresh_clock(&self, agent: &Arc<dyn Agent>) {
        let stale = self
            .lock()
            .clock_set
            .is_none_or(|at| at.elapsed() > Duration::from_secs(10));
        if stale {
            let _ = self.set_clock(agent);
        }
    }

    fn agent_event(self: &Arc<Self>, event: AgentEvent) {
        match event {
            AgentEvent::Guest(Event::Exited {
                container,
                stdio,
                exit_code,
                oom,
                ..
            }) => {
                let engine = Arc::clone(self);
                // On a thread of its own: an exit waits for the process's last output, and one container's
                // must not hold back another's.
                let _ = std::thread::Builder::new()
                    .name("exit".into())
                    .stack_size(512 * 1024)
                    .spawn(move || engine.exited(&container, Some(&stdio), exit_code, oom));
            }
            AgentEvent::Guest(Event::Pressure { level }) => {
                self.end_reclaim();
                self.balloon_pressure();
                let mut inner = self.lock();
                inner.problem = Some(fault(
                    ErrorCode::Host,
                    format!("the VM is short of memory ({level})"),
                ));
                self.emit(&mut inner, What::Engine, None);
            }
            AgentEvent::Guest(Event::SocketConnection { stdio, .. }) => {
                // A program in a container connected to the engine's own socket (Testcontainers' Ryuk binds it):
                // the stream is served as any client of the engine is.
                let Some(agent) = self.lock().agent.clone() else {
                    return;
                };
                if let Some(stream) = agent.open_stream(&stdio).ok().and_then(|s| s.unix()) {
                    crate::serve::connection(self, stream);
                }
            }
            AgentEvent::Gone => self.agent_gone(),
            // Events of protocol additions this engine does nothing with yet (a container's connection to the
            // engine's socket, the data disk's level): ignored, as the protocol's rules of change ask.
            AgentEvent::Guest(_) => {}
        }
    }

    /// The control connection ended without this engine closing it: the VM died. Everything that ran is gone.
    fn agent_gone(self: &Arc<Self>) {
        let lost: Vec<String> = {
            let mut inner = self.lock();
            if inner.agent.take().is_none() {
                return;
            }
            inner.held.clear();
            inner.clock_set = None;
            self.net_reset(&mut inner);
            inner.problem = Some(fault(ErrorCode::WakeFailed, "the VM stopped unexpectedly"));
            let _ = inner.vm.stopped(now_ms());
            let running = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused) && !c.asleep
            };
            inner
                .store
                .containers
                .values()
                .filter(running)
                .map(|c| c.id.clone())
                .collect()
        };
        for id in lost {
            self.exited(&id, None, LOST, false);
        }
        let mut inner = self.lock();
        self.emit(&mut inner, What::Engine, None);
    }

    /// The idle reclaim: when the VM has had nothing running for a while and something ran since the last one.
    fn schedule_reclaim(self: &Arc<Self>) {
        let Some(idle) = self.config.reclaim_idle_ms else {
            return;
        };
        let engine = Arc::clone(self);
        self.timers.after(Duration::from_millis(idle), move || {
            let quiet = {
                let mut inner = engine.lock();
                let quiet = inner.vm.holds() == 0 && inner.agent.is_some() && inner.touched;
                if quiet {
                    inner.touched = false;
                }
                quiet
            };
            // Nothing to take back from a VM at about a fresh one's footprint (seen: 99 MB -> 99 MB, 2 s of the
            // VM's CPU, again and again after every `docker run --rm` on a VM that had just booted).
            let fresh = u64::from(engine.config.memory_mb) / 20;
            let held = engine.vmm.status().map_or(0, |s| s.footprint_bytes >> 20);
            if quiet && held > fresh + 48 {
                engine.reclaim(super::reclaim::FLOOR_MB, false);
            }
        });
    }

    pub(crate) fn schedule_vm_tick(self: &Arc<Self>) {
        if self.lock().vm.holds() == 0 {
            self.schedule_reclaim();
        }
        let Some(at) = self.lock().vm.deadline() else {
            return;
        };
        let engine = Arc::clone(self);
        let wait = Duration::from_millis(at.saturating_sub(now_ms()) + 1);
        self.timers.after(wait, move || engine.vm_tick());
    }

    fn vm_tick(self: &Arc<Self>) {
        let action = self.lock().vm.tick(now_ms());
        if action == Some(VmAction::Stop) {
            let _ = self.stop_vm();
        }
    }

    /// Carries out the policy's `Stop`: the agent's connection is closed, the helper asks the agent to shut
    /// down and stops the VM, and the policy is told.
    fn stop_vm(self: &Arc<Self>) -> Result<(), Fault> {
        let _one = self
            .waking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let agent = {
            let mut inner = self.lock();
            inner.held.clear();
            inner.clock_set = None;
            self.net_reset(&mut inner);
            self.emit(&mut inner, What::Engine, None);
            inner.agent.take()
        };
        if let Some(agent) = agent {
            agent.close();
        }
        let stopped = self.vmm.stop(Duration::from_secs(3));
        let again = {
            let mut inner = self.lock();
            let again = inner.vm.stopped(now_ms());
            self.emit(&mut inner, What::Engine, None);
            again
        };
        if again == Some(VmAction::Start) {
            // Something asked for the VM while it was stopping; the policy is already "starting".
            self.lock().vm.start_failed();
        }
        stopped
    }

    /// `engine.wake`: the VM is started now.
    ///
    /// # Errors
    /// `wake-failed`.
    pub fn wake(self: &Arc<Self>) -> Result<EngineView, Fault> {
        self.because("control: engine.wake");
        self.agent()?;
        Ok(self.engine_view())
    }

    /// `engine.stop`: every container is stopped, then the VM.
    ///
    /// # Errors
    /// A container that would not stop, or a VM that would not.
    pub fn stop_engine(self: &Arc<Self>) -> Result<EngineView, Fault> {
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
            match self.stop(&id, None) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
        }
        let action = {
            let mut inner = self.lock();
            let action = inner.vm.set_warm(WarmWindow::Off, now_ms());
            let _ = inner
                .vm
                .set_warm(WarmWindow::For(self.config.warm_ms), now_ms());
            action
        };
        if action == Some(VmAction::Stop) {
            self.stop_vm()?;
        } else if self.lock().vm.state() == VmState::Up {
            return Err(fault(
                ErrorCode::Conflict,
                "the VM is still in use and was not stopped",
            ));
        }
        Ok(self.engine_view())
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
            let up = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused) && !c.asleep
            };
            let running = inner.store.containers.values().filter(up).count();
            (
                vm,
                inner.step.clone(),
                inner.problem.clone(),
                running,
                inner.vm.deadline(),
                inner.agent.is_some(),
            )
        };
        let (calibration, last_reclaim) = {
            let inner = self.lock();
            (inner.calibration.clone(), inner.last_reclaim)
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
        }
    }

    /// At daemon start: if a VM is still running from a daemon before, take it up (which reconciles); if none
    /// is, nothing that the state says runs does, and restart policies say what starts with the engine.
    pub fn resume(self: &Arc<Self>) {
        // Sleeping containers are running to their clients: their published ports are listened on again, and a
        // connection wakes them. A `--rm` container whose daemon died before it could be removed is removed.
        let (sleepers, finished): (Vec<_>, Vec<_>) = {
            let inner = self.lock();
            let all = inner.store.containers.values();
            let sleepers = all
                .clone()
                .filter(|c| c.asleep && !c.bound.is_empty())
                .cloned()
                .collect();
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
        if self.vmm.running() {
            let _ = self.agent();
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

    /// Before the daemon exits with a warm VM: the VM is told when to stop by itself.
    ///
    /// A VM that holds something (a running container), or whose warm window is "never", is left with no
    /// deadline: the next daemon takes it over. One not up yet gets a whole window from now. Never "now": a
    /// deadline is not a way to stop a VM (stopping is done by a daemon that is connected).
    pub fn hand_over(&self) {
        let (deadline, window, holds, connected) = {
            let inner = self.lock();
            (
                inner.vm.deadline(),
                inner.vm.window(),
                inner.vm.holds(),
                inner.agent.is_some(),
            )
        };
        if !connected || holds > 0 {
            return;
        }
        let at = deadline.or_else(|| window.map(|w| now_ms().saturating_add(w)));
        if let Some(at) = at {
            // A deadline already past (the policy would have stopped the VM at its next tick) is moved ten
            // seconds on: never "now", which would start a shutdown that a daemon starting this instant meets.
            self.vmm
                .set_deadline(Some(at.max(now_ms().saturating_add(10_000))));
        }
    }

    pub(crate) fn ticket_for(id: &str, generation: u64) -> StreamTicket {
        StreamTicket(format!(
            "c-{}-{generation}-{}",
            id.get(..12).unwrap_or(id),
            now_ms()
        ))
    }
}
