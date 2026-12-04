//! When the VM sleeps: the timers that put an idle VM to sleep (the idle reclaim, the heavy sleep, the warm
//! window's deadline), the stop itself, and the deadline handed to the helper when the daemon exits.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_policy::VmAction;
use doze_containers_proto::Fault;
use doze_fs::fs::Fs;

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
            // 316 MB -> 317 MB after a postgres, 1 Dec), and it would empty the guest's page cache for nothing.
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
}
