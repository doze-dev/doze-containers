//! A late run, looked at now and then until it is ready or asleep: whether its probe passes by now, and whether it is
//! at work. Which of them may be put to sleep is `doze-containers-policy`'s to say ([`Going`]); this file gives it what it
//! decides by, the container's CPU time and written bytes as the agent's `stats` has them. The guest is asked for them with the look at the
//! probe, and once more when its sleep rule is about to have it.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_policy::{Going, ReadyAction, Used};
use doze_fs::fs::Fs;

use super::run::clock;
use crate::engine::{Engine, Runtime};
use crate::state::What;

/// A run (its generation), and which way of judging it.
type Judged = (u64, u64);

/// The late run of `runtime`, if it has one.
fn late(runtime: &Runtime) -> Option<Judged> {
    let run = runtime.ready.is_late() && runtime.ticket.is_some();
    run.then_some((runtime.generation, runtime.ready.chain))
}

impl<F: Fs> Engine<F> {
    fn late_run(&self, id: &str) -> Option<Judged> {
        self.lock().runtime.get(id).and_then(late)
    }

    /// The next look at a late run, and those after it.
    pub(super) fn look_late_in(self: &Arc<Self>, id: &str) {
        let Some(judged) = self.late_run(id) else {
            return;
        };
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let wait = Duration::from_millis(self.config.late_look_ms);
        self.timers.after(wait, move || {
            if engine.late_run(&id) == Some(judged) && engine.look_at_work(&id) {
                engine.look_again(&id);
                engine.look_late_in(&id);
            }
        });
    }

    /// Whether a late run has worked since the last look, and what follows from it: everyone listening is told when it
    /// changes what the run is at, and its idle time begins when it does nothing. `false`: it need not be looked at
    /// again, for nothing waits to put it to sleep.
    fn look_at_work(self: &Arc<Self>, id: &str) -> bool {
        let Some(judged) = self.late_run(id) else {
            return false;
        };
        #[cfg(test)]
        crate::testkit::wakes::woke(self, "late");
        let used = self.used_by_now(id);
        let (told, going, sleeps) = {
            let mut inner = self.lock();
            let stacked = inner
                .store
                .containers
                .get(id)
                .is_some_and(|c| c.stack.is_some());
            let runtime = inner.runtime.get_mut(id);
            let Some(runtime) = runtime.filter(|r| late(r) == Some(judged)) else {
                return false;
            };
            let run = &mut runtime.ready;
            run.work.read(clock(), used);
            let worked = run.work.judged();
            let told = run
                .machine
                .looked(clock(), self.config.setting_up_ms, worked);
            let going = run.machine.going();
            (
                told == ReadyAction::Tell,
                going,
                runtime.service.is_some() || stacked,
            )
        };
        if told {
            {
                let mut inner = self.lock();
                self.emit(&mut inner, What::Container { id: id.to_owned() }, None);
                self.changed.notify_all();
            }
            if going == Some(Going::Quiet) {
                self.touch_service(id);
            }
        }
        sleeps || going != Some(Going::Quiet)
    }

    /// The sleep rule of a container is about to have it: one that is late and has gone back to work since the last look
    /// is seen to be.
    pub(in crate::engine) fn look_before_sleep(self: &Arc<Self>, id: &str) {
        let quiet = {
            let inner = self.lock();
            let runtime = inner.runtime.get(id).filter(|r| !r.frozen);
            runtime.is_some_and(|r| r.ready.machine.going() == Some(Going::Quiet))
        };
        if quiet {
            let _ = self.look_at_work(id);
        }
    }

    /// The engine begins to run a command in run `generation` of a container. If that run is late, what the command uses is
    /// not to count as the container's work: `true`, and [`Engine::command_ended`] is owed.
    pub(in crate::engine) fn command_begins(self: &Arc<Self>, id: &str, generation: u64) -> bool {
        let is_it = |run: Judged| run.0 == generation;
        if !self.late_run(id).is_some_and(is_it) {
            return false;
        }
        let used = self.used_by_now(id);
        let mut inner = self.lock();
        let runtime = inner.runtime.get_mut(id);
        let Some(runtime) = runtime.filter(|r| late(r).is_some_and(is_it)) else {
            return false;
        };
        runtime.ready.work.set_aside(clock(), used);
        true
    }

    /// That command is over.
    pub(in crate::engine) fn command_ended(self: &Arc<Self>, id: &str, generation: u64) {
        let used = self.used_by_now(id);
        let mut inner = self.lock();
        let runtime = inner.runtime.get_mut(id);
        if let Some(runtime) = runtime.filter(|r| r.generation == generation) {
            runtime.ready.work.resume(clock(), used);
        }
    }

    /// What a container's processes have used in all, as the agent has it now.
    fn used_by_now(self: &Arc<Self>, id: &str) -> Option<Used> {
        let all = self.stats_all()?;
        all.iter().find(|s| s.container == id).map(|s| Used {
            cpu_usec: s.cpu_usec,
            written_bytes: s.written_bytes,
        })
    }
}
