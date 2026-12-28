//! The VM's life: woken by the first need, kept for the warm window, found again by a daemon that comes back.

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Event, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::reconcile::Taken;
use super::{Engine, fault};
use crate::agent::{Agent, AgentEvent};
use crate::state::{Phase, What};
use crate::util::{now_ms, now_nanos};

mod control;
mod hold;
mod sleep;
mod warm;

pub(crate) use hold::VmHold;
pub(crate) use warm::initial;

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
            // Waking since now: the time it slept is not part of the wake (`waking 11s` was the sleep's clock).
            inner.vm_since_ms = Some(now_ms());
            inner.step = Some("boot".into());
            inner.problem = None;
            self.emit(&mut inner, What::Engine, None);
        }
        let began = self.clock.now();
        let (booted, taken) = match self.boot() {
            Ok((agent, taken)) => (Ok(agent), taken),
            Err(why) => (Err(why), Vec::new()),
        };
        let mut inner = self.lock();
        let step = inner.step.take();
        match &booted {
            Ok(agent) => {
                // Up, and whether it stays is the tick's to say (set below): with no warm window and nothing
                // holding it the policy says `Stop` at once, which was dropped here and left it "stopping".
                inner.vm.came_up(now_ms());
                inner.slept_because = None;
                inner.agent = Some(Arc::clone(agent));
                inner.vm_since_ms = Some(now_ms());
                self.woke(&mut inner, began);
                self.need_over(&mut inner, super::needs::WAKE_FAILED, "");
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
                self.wake_failed(&mut inner, step.clone(), why);
                // Kept while the engine reads `failed`: the step it failed at is part of what went wrong.
                inner.step = step;
            }
        }
        self.emit(&mut inner, What::Engine, None);
        // Whoever waits for the VM to be up (a meter that sleeps while it sleeps) looks again.
        self.changed.notify_all();
        drop(inner);
        self.watch_taken(taken);
        // After the engine's lock is let go: the poller's lock is held across the registration of watched
        // folders, which can be slow, and a wake that waited for it here held the whole engine.
        if booted.is_ok() {
            self.tell_poller();
        }
        self.schedule_vm_tick();
        booted
    }

    /// A wake has ended well: it is announced with its cause, its length and its stages, and it joins the
    /// machine's own record of what a wake costs here.
    fn woke(self: &Arc<Self>, inner: &mut super::Inner<F>, began: Instant) {
        let ready = self.clock.now();
        let took_ms = super::clock::millis(began, ready);
        let marks = {
            let mut stages = self
                .stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let marks = stages.clone();
            // A wake no start waits on (`dzc-test engine wake`, a `docker images`) ends here: a start that comes later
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
        let client = inner.wake_client.take();
        inner.vm_woke = Some(super::rouse::VmWoke {
            began,
            ready,
            took_ms,
            stages: stages.iter().map(|(name, _)| name.clone()).collect(),
        });
        inner.calibration.wake_ms.push(took_ms);
        let extra = inner.calibration.wake_ms.len().saturating_sub(20);
        inner.calibration.wake_ms.drain(..extra);
        let wake = crate::state::WakeRecord {
            cause,
            took_ms,
            stages,
            at_ms: now_ms(),
            client,
        };
        inner.calibration.last_wake = Some(wake.clone());
        self.save_calibration(inner);
        let docker = super::rouse::daemon_wake(&wake);
        self.emit(inner, wake.told(None), Some(docker));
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

    /// A wake has reached `step` (`agent`, `mounts`): everyone listening is told, so "starting" always has a name.
    fn at_step(&self, step: &str) {
        let mut inner = self.lock();
        inner.step = Some(step.to_owned());
        self.emit(&mut inner, What::Engine, None);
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

    /// The agent of a VM that is up, and the runs in it that were taken over from the daemon before this one.
    fn boot(self: &Arc<Self>) -> Result<(Arc<dyn Agent>, Vec<Taken>), Fault> {
        *self
            .stages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vec![("begin", self.clock.now())];
        self.disk_is_there()?;
        self.lock().guest_volumes = None;
        let existed = self.vmm.ensure()?;
        self.stage("helper started, sockets bound");
        self.at_step("agent");
        let (tx, rx) = channel();
        let agent = self.vmm.connect(tx)?;
        // Not what keeps the engine: the engine holds the connection whose end ends this thread.
        let engine = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("agent-events".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                for event in rx {
                    let Some(engine) = engine.upgrade() else {
                        return;
                    };
                    engine.agent_event(event);
                }
            })
            .map_err(|e| fault(ErrorCode::Host, e.to_string()))?;
        self.stage("kernel booted, agent ready");
        self.watch_flushes(existed);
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
        self.at_step("mounts");
        if existed {
            // Before the reconcile, which may end containers and so change names and rules.
            self.net_adopt_networks(&agent);
            self.adopt_shares(&agent);
        } else {
            let mut inner = self.lock();
            self.net_reset(&mut inner);
            // A new VM's bind device shows nothing.
            inner.shares.clear();
        }
        let taken = self.reconcile(&agent, existed)?;
        if existed {
            self.net_adopt(&agent);
        }
        self.stage("clock set, agent's list reconciled");
        Ok((agent, taken))
    }

    /// The guest has no clock of its own, and a suspended VM's clock stops: set after every wake of the VM, and
    /// again before a start when the Mac may have slept since ([`clock_stale`]). It used to be set again before
    /// every start once it was 10 s old: one agent round trip on the path of every start after an idle spell
    /// (1.0 to 1.5 ms there, measured), for a Mac that had not slept.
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
            // A moment, and no problem of the VM's: the kernel says it too when one container meets its own limit
            // and the rest has room. Whoever is killed for want of memory is told which limit it was (`needs/oom.rs`).
            AgentEvent::Guest(Event::Pressure { .. }) => {
                self.end_reclaim();
                self.balloon_pressure();
            }
            AgentEvent::Guest(Event::SocketConnection { socket, stdio, .. })
                if socket == crate::build::kit::REGISTRY_SOCKET =>
            {
                // The builder reaching the engine's registry on its own loopback (`engine-ports`).
                self.serve_builder_registry(&stdio);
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
            AgentEvent::Guest(Event::Disk {
                full,
                disk_bytes,
                disk_free_bytes,
            }) => {
                let mut inner = self.lock();
                self.disk_level(&mut inner, full, disk_bytes, disk_free_bytes);
            }
            AgentEvent::Gone => self.agent_gone(),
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
            // Not `stopped`: that starts the VM again for its holds, and nothing here boots one (the policy read
            // "waking" from then on). What held it lets go below, each for itself.
            inner.vm.died();
            inner.vm_since_ms = Some(now_ms());
            self.execs_lost(&mut inner);
            // One that was going to sleep has a process until it is seen to end, too.
            let ran = |id: &String| inner.runtime.get(id).is_some_and(|r| r.ticket.is_some());
            let running = |c: &&crate::state::ContainerRecord| {
                matches!(c.phase, Phase::Running | Phase::Paused) && (!c.asleep || ran(&c.id))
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
