//! When the VM sleeps: the timers that put an idle VM to sleep (the idle reclaim, the heavy sleep, the warm
//! window's deadline), the stop itself, and the deadline handed to the helper when the daemon exits.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_policy::{Vm, VmAction, WarmWindow};
use doze_containers_proto::Fault;
use doze_containers_proto::guest::SHUTDOWN_SECS;
use doze_fs::fs::Fs;

use crate::agent::Agent;
use crate::engine::Engine;
use crate::state::What;
use crate::util::now_ms;

impl<F: Fs> Engine<F> {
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
            // 316 MB -> 317 MB after a postgres), and it would empty the guest's page cache for nothing.
            if quiet
                && crate::engine::reclaim::worth_reclaiming(engine.vmm.status(), &engine.config)
            {
                engine.reclaim(crate::engine::reclaim::FLOOR_MB, false);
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

    pub(crate) fn vm_tick(self: &Arc<Self>) {
        // Looked at first without the wake's lock: a tick that has nothing to do (a use moved the window, or a
        // wake is under way) does not wait for a boot.
        let due = self.lock().vm.deadline().is_some_and(|at| now_ms() >= at);
        if due {
            let _ = self.settle_vm(None, |vm| vm.tick(now_ms()));
        }
    }

    /// Asks the policy something that may end in `Stop` (the clock moved, the pressure changed, a hold was let
    /// go) and, if it does, stops the VM: whether it stopped one.
    ///
    /// The decision and the stop are one step to everything else. The policy is asked under the wake's lock, and
    /// in the moment it says `Stop` the engine no longer has an agent: a request that held the VM before (a start
    /// in flight holds it from before it takes the agent) keeps it up, and one that comes after finds no agent,
    /// waits for the stop under the wake's lock and boots a VM of its own. Before, the policy was asked first and
    /// the agent taken away later, and a start that ran across the warm window's end had its agent closed under
    /// it ("unexpected EOF: the guest powered off").
    ///
    /// `why` is said as `slept_because` while it sleeps, when it stops before its window ran out (`None`: on
    /// schedule).
    ///
    /// # Errors
    /// A VM that would not stop.
    pub(crate) fn settle_vm(
        self: &Arc<Self>,
        why: Option<String>,
        ask: impl FnOnce(&mut Vm) -> Option<VmAction>,
    ) -> Result<bool, Fault> {
        let _one = self
            .waking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let agent = {
            let mut inner = self.lock();
            if ask(&mut inner.vm) != Some(VmAction::Stop) {
                return Ok(false);
            }
            inner.agent.take()
        };
        // Nothing runs in it: nobody is waited for.
        let grace = Duration::from_secs(3);
        self.stop_vm_locked(agent, why, grace).map(|()| true)
    }

    /// Stops the VM now if nothing holds it, whatever is left of its warm window (`engine.stop`, a heavy idle
    /// VM): whether it stopped one.
    ///
    /// # Errors
    /// A VM that would not stop.
    pub(crate) fn stop_idle_vm(self: &Arc<Self>, why: String) -> Result<bool, Fault> {
        self.settle_vm(Some(why), |vm| {
            let warm = vm.warm();
            let action = vm.set_warm(WarmWindow::Off, now_ms());
            let _ = vm.set_warm(warm, now_ms());
            action
        })
    }

    /// Stops the VM whatever the policy says: for one whose agent this engine does not have (a VM that could not
    /// be taken over), and for a Linux host's agent when the daemon exits. A VM in use is stopped by
    /// [`Engine::settle_vm`] only.
    pub(crate) fn stop_vm(self: &Arc<Self>, why: String) -> Result<(), Fault> {
        let _one = self
            .waking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let agent = self.lock().agent.take();
        // Containers may run in it: the agent asks them to end, then kills the rest and unmounts.
        let grace = Duration::from_secs(u64::from(SHUTDOWN_SECS) + 2);
        self.stop_vm_locked(agent, Some(why), grace)
    }

    /// Carries out a `Stop`, with the wake's lock held and the agent already taken from the engine: the agent's
    /// connection is closed, the helper asks the agent to shut down and stops the VM, and the policy is told.
    fn stop_vm_locked(
        self: &Arc<Self>,
        agent: Option<Arc<dyn Agent>>,
        why: Option<String>,
        grace: Duration,
    ) -> Result<(), Fault> {
        // What the volumes hold is measured while the agent can say: asleep, the last sizes are what is shown.
        if let Some(agent) = &agent {
            self.measure_volumes(agent.as_ref());
        }
        {
            let mut inner = self.lock();
            inner.slept_because = why;
            inner.held.clear();
            inner.clock_set = None;
            self.net_reset(&mut inner);
            self.emit(&mut inner, What::Engine, None);
        }
        if let Some(agent) = agent {
            agent.close();
        }
        let stopped = self.vmm.stop(grace);
        let again = {
            let mut inner = self.lock();
            let again = inner.vm.stopped(now_ms());
            inner.vm_since_ms = Some(now_ms());
            self.emit(&mut inner, What::Engine, None);
            again
        };
        if again == Some(VmAction::Start) {
            // Something asked for the VM while it was stopping; the policy is already "starting".
            self.lock().vm.start_failed();
        }
        stopped
    }

    /// Lets go of a hold on the VM that ended without a process to carry it on (a start that failed), and stops
    /// the VM if its window is over with that.
    pub(crate) fn release_vm(self: &Arc<Self>) {
        let _ = self.settle_vm(None, |vm| vm.release(now_ms()));
        self.schedule_vm_tick();
    }

    /// Before the daemon exits with a warm VM: the VM is told when to stop by itself.
    ///
    /// A VM that holds something (a running container), or whose warm window is "never", is left with no
    /// deadline: the next daemon takes it over. One not up yet gets a whole window from now. Never "now": a
    /// deadline is not a way to stop a VM (stopping is done by a daemon that is connected).
    ///
    /// Returns what stays, for the log: a helper without its daemon looks like one that was forgotten.
    pub fn hand_over(self: &Arc<Self>) -> Option<String> {
        let (deadline, window, holds, connected, running) = {
            let inner = self.lock();
            (
                inner.vm.deadline(),
                inner.vm.window(),
                inner.vm.holds(),
                inner.agent.is_some(),
                inner.running(),
            )
        };
        if !connected {
            return None;
        }
        if holds > 0 {
            return Some(format!(
                "containers running: {running}, left so for the next daemon; `dzc engine stop --force` ends all of it"
            ));
        }
        // No helper keeps a deadline on a Linux host: an agent with nothing running stops with the daemon (it would
        // be the engine's only process left; a new one starts in milliseconds). One that holds containers stays,
        // and the next daemon takes it over.
        if self.config.hosted {
            // Asked again under the wake's lock: a start that began since holds it.
            let _ = self.settle_vm(None, |vm| (vm.holds() == 0).then_some(VmAction::Stop));
            return None;
        }
        let at = deadline.or_else(|| window.map(|w| now_ms().saturating_add(w)));
        let Some(at) = at else {
            return Some("the virtual machine stays up for the next daemon".to_owned());
        };
        // A deadline already past (the policy would have stopped the VM at its next tick) is moved ten seconds on:
        // never "now", which would start a shutdown that a daemon starting this instant meets.
        let now = now_ms();
        let at = at.max(now.saturating_add(10_000));
        self.vmm.set_deadline(Some(at));
        let secs = at.saturating_sub(now).div_ceil(1000);
        Some(format!(
            "the virtual machine stays warm for the next daemon, and stops by itself in {secs} s"
        ))
    }
}
