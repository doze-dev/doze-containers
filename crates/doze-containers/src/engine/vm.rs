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
/// The guest's clock is set again before a start when the Mac's clock has run this much further than the
/// engine's monotonic one since it was last set: the Mac slept (the VM's clock stops with it), or its clock was
/// stepped.
const CLOCK_SLACK: Duration = Duration::from_secs(1);
/// ...and in any case when it was last set this long ago.
const CLOCK_MAX_AGE: Duration = Duration::from_secs(600);

/// Whether the guest's clock needs setting before a start, from how long ago it was set by the engine's monotonic
/// clock (which on macOS stands still while the Mac sleeps) and by the wall clock (`None`: the wall clock went
/// back).
pub(crate) fn clock_stale(monotonic: Duration, wall: Option<Duration>) -> bool {
    wall.is_none_or(|wall| monotonic.abs_diff(wall) > CLOCK_SLACK) || monotonic > CLOCK_MAX_AGE
}

impl<F: Fs> Engine<F> {
    /// The agent, waking the VM if it sleeps. Nothing here retries: a failed wake is reported, recorded as the
    /// engine's problem, and the next request tries again.
    ///
    /// # Errors
    /// `wake-failed` with the reason.
    pub fn agent(self: &Arc<Self>) -> Result<Arc<dyn Agent>, Fault> {
        self.agent_of(false)
    }

    /// Takes over the VM a daemon before this one left running (warm, or holding containers), if there is one:
    /// whether this daemon now has its agent. Never starts a VM: whether one runs is looked at under the wake's
    /// lock, so a VM stopped meanwhile (`engine stop` from a client that came first) is not booted again.
    pub(crate) fn take_over_vm(self: &Arc<Self>) -> bool {
        self.agent_of(true).is_ok()
    }

    fn agent_of(self: &Arc<Self>, only_running: bool) -> Result<Arc<dyn Agent>, Fault> {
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
        if only_running && !self.vmm.running() {
            return Err(fault(ErrorCode::WakeFailed, "no VM runs to take over"));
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
    /// again before a start when the Mac may have slept since ([`clock_stale`]). It used to be set again before
    /// every start once it was 10 s old: one agent round trip on the path of every start after an idle spell
    /// (1.0 to 1.5 ms there, measured 1 Dec), for a Mac that had not slept.
    pub(crate) fn set_clock(&self, agent: &Arc<dyn Agent>) -> Result<(), Fault> {
        let unix_nanos = u64::try_from(now_nanos()).unwrap_or(u64::MAX);
        let (at, wall) = (Instant::now(), std::time::SystemTime::now());
        agent.call(Op::SetClock { unix_nanos })?;
        self.lock().clock_set = Some((at, wall));
        Ok(())
    }

    pub(crate) fn refresh_clock(&self, agent: &Arc<dyn Agent>) {
        let stale = self
            .lock()
            .clock_set
            .is_none_or(|(at, wall)| clock_stale(at.elapsed(), wall.elapsed().ok()));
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
            // VM's CPU, again and again after every `docker run --rm` on a VM that had just booted), nor from one
            // whose pages are all in the Mac's RAM: the balloon frees only those macOS has compressed (seen:
            // 316 MB -> 317 MB after a postgres, 1 Dec), and it would empty the guest's page cache for nothing.
            if quiet && super::reclaim::worth_reclaiming(engine.vmm.status(), &engine.config) {
                engine.reclaim(super::reclaim::FLOOR_MB, false);
            }
        });
    }

    /// `Config::sleep_heavy_ms`: once the VM has been idle that long, a heavy one sleeps.
    fn schedule_heavy_sleep(self: &Arc<Self>) {
        let (Some(after), Some(deadline)) = (self.config.sleep_heavy_ms, self.lock().vm.deadline())
        else {
            return;
        };
        let engine = Arc::clone(self);
        self.timers.after(Duration::from_millis(after), move || {
            engine.sleep_if_heavy(deadline)
        });
    }

    pub(crate) fn schedule_vm_tick(self: &Arc<Self>) {
        if self.lock().vm.holds() == 0 {
            self.schedule_reclaim();
            self.schedule_heavy_sleep();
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
    pub(crate) fn stop_vm(self: &Arc<Self>) -> Result<(), Fault> {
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
        // A VM the last daemon left running (it exited idle and left the VM its warm window) is this one's to
        // stop: taken over first, so its containers are stopped and the guest shut down as usual. Before, a
        // daemon started just for `dzc engine stop` had not taken it over yet and stopped nothing.
        let adopted = self.take_over_vm();
        if !adopted && self.vmm.running() {
            // Its agent could not be reached: the helper is stopped anyway (and killed if it will not go).
            self.stop_vm()?;
        }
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
        self.resume_state();
        self.resumed();
    }

    fn resume_state(self: &Arc<Self>) {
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

    /// Before the daemon exits with a warm VM: the VM is told when to stop by itself.
    ///
    /// A VM that holds something (a running container), or whose warm window is "never", is left with no
    /// deadline: the next daemon takes it over. One not up yet gets a whole window from now. Never "now": a
    /// deadline is not a way to stop a VM (stopping is done by a daemon that is connected).
    pub fn hand_over(self: &Arc<Self>) {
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
        // No helper keeps a deadline on a Linux host: an agent with nothing running stops with the daemon (it would
        // be the engine's only process left; a new one starts in milliseconds). One that holds containers stays,
        // and the next daemon takes it over.
        if self.config.hosted {
            let _ = self.stop_vm();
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::clock_stale;

    /// The guest's clock is set again before a start only when the Mac may have slept or its clock moved: not
    /// after an idle spell as such (which cost every start after 10 s of idle one agent round trip).
    #[test]
    fn the_clock_is_set_again_only_when_the_mac_slept_or_its_clock_moved() {
        let s = Duration::from_secs;
        assert!(!clock_stale(s(30), Some(s(30))), "30 s idle, no sleep");
        assert!(
            !clock_stale(s(300), Some(s(300) + Duration::from_millis(200))),
            "5 min, a little jitter"
        );
        assert!(clock_stale(s(30), Some(s(3630))), "the Mac slept an hour");
        assert!(
            clock_stale(s(30), Some(s(20))),
            "the Mac's clock was stepped back"
        );
        assert!(
            clock_stale(s(30), None),
            "the wall clock went back past the setting"
        );
        assert!(clock_stale(s(601), Some(s(601))), "set ten minutes ago");
    }
}
