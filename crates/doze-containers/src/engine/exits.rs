//! What follows a process's end: the record, the restart policy, the removal of a `--rm` container.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::StreamTicket;
use doze_fs::fs::Fs;
use doze_runspec::{Exit, RestartDecision};

use super::Engine;
use crate::state::Phase;
use crate::util::now_ms;

/// How long an exit waits for the process's last output to reach the log. It is in the connection to the agent when the
/// exit is told, and nobody who does not read holds it back: only its disk, or a connection whose end was lost, does.
const LAST_OUTPUT: Duration = Duration::from_secs(10);
/// The same for a container that was stopped or put to sleep, or whose VM has gone: somebody waits for that.
const STOPPED_OUTPUT: Duration = Duration::from_secs(2);

/// Whether the run an exit is of is still the container's, once its last output has been waited for. Meanwhile the VM may
/// have gone away, which ended the run, and the container may have been started since: that run is not this exit's to end.
fn still_its_run(record: &crate::state::ContainerRecord, ticket: Option<&StreamTicket>) -> bool {
    matches!(record.phase, Phase::Running | Phase::Paused)
        && ticket.is_none_or(|t| record.ticket.as_deref() == Some(t.0.as_str()))
}

impl<F: Fs> Engine<F> {
    /// A process ended. `ticket` says which one when the agent reported it; `None` is "whatever ran in this
    /// container" (the VM went away, or a reconcile found it gone). Does nothing for a container that is not
    /// running or a process that is not its current one, so the same exit may be reported twice.
    pub(crate) fn exited(
        self: &Arc<Self>,
        id: &str,
        ticket: Option<&StreamTicket>,
        code: i32,
        oom: bool,
    ) {
        if ticket.is_some_and(|t| self.exec_exited(t, code)) {
            return;
        }
        let Some(waits) = self.current_process(id, ticket, code, oom) else {
            return;
        };
        if let Some((hub, run)) = waits {
            self.last_output(id, &hub, run, ticket.is_none());
        }
        let mut inner = self.lock();
        let Some(mut record) = inner.store.containers.get(id).cloned() else {
            return;
        };
        if !still_its_run(&record, ticket) {
            return;
        }
        let slept = record.asleep;
        let runtime = inner.runtime.entry(id.to_owned()).or_default();
        let had_process = runtime.ticket.take().is_some();
        runtime.exits += 1;
        runtime.health = None;
        runtime.ready.ended();
        self.close_held(self.holds.waiting(id));
        let generation = runtime.generation;
        let ran_for = runtime.started.map_or(Duration::ZERO, |at| at.elapsed());
        let exit = Exit {
            code,
            ran_for,
            user_stopped: record.user_stopped,
        };
        let decision = if slept {
            RestartDecision::StayStopped
        } else {
            runtime.restart.on_exit(record.request.restart, exit)
        };
        let restarts = runtime.restart.restarts();
        if had_process {
            // Let go without deciding: a `Stop` cannot be carried out here (this may run inside a wake, and the
            // stop needs the wake's lock). With no warm window the tick set below is due at once.
            inner.vm.let_go(now_ms());
        }
        if !slept {
            record.phase = Phase::Exited;
            record.exit_code = Some(code);
            record.oom = oom;
            record.finished_ms = Some(now_ms());
        }
        super::written(
            inner.store.put_container(record.clone(), false),
            "a container's exit",
        );
        if !slept {
            self.announce_exit(&mut inner, &record);
        }
        // Asked for: the user's stop, the engine's sleep, or a VM that went away (no ticket).
        let asked = record.user_stopped || slept || ticket.is_none();
        self.exit_noted(&mut inner, &record, code, asked);
        if !slept {
            self.oom_noted(&mut inner, &record, code, oom);
        }
        // Until its network is let go too, `stop` waits (`holds_ports`), and so does the next start (`has_left`): one
        // that joined the network before this exit has left it would have its addresses and ports taken away.
        inner.ports_closing.insert(id.to_owned());
        drop(inner);
        // Its addresses are free again. Its listeners on the Mac stay while it only sleeps: a connection wakes it.
        // Before anyone waiting on the exit is told (`docker stop`, and so `docker restart`, which binds the same
        // ports again at once: it failed 9 times in 20 with "failed to bind host port" when told first).
        self.net_leave(id);
        if slept {
            self.lock().ports_closing.remove(id);
        } else {
            self.close_ports(id);
        }
        self.changed.notify_all();
        self.schedule_vm_tick();
        if !slept {
            self.after_exit(&record, decision, generation, restarts);
        }
    }

    /// Waits for a process's last output to reach the log and those attached to it. After this its run is over on the hub
    /// and in the log, whatever becomes of its stream: the next one has both for itself.
    fn last_output(&self, id: &str, hub: &super::Hub, run: u64, gone: bool) {
        hub.ended(run);
        let asked = gone
            || self
                .inspect(id)
                .is_ok_and(|record| record.user_stopped || record.asleep);
        let patience = if asked { STOPPED_OUTPUT } else { LAST_OUTPUT };
        if hub.wait_run(run, patience) {
            return;
        }
        if let Ok(log) = self.logs.of(id) {
            super::written(log.finish(run), "a container's log");
        }
        hub.end_of(run);
    }

    /// What an exit asks for once it is recorded and told: the removal of a `--rm` container, or the restart its
    /// policy decided.
    fn after_exit(
        self: &Arc<Self>,
        record: &crate::state::ContainerRecord,
        decision: RestartDecision,
        generation: u64,
        restarts: u32,
    ) {
        if record.auto_remove {
            let _ = self.remove(&record.id, true, true);
        } else if let RestartDecision::RestartAfter(delay) = decision {
            let (engine, id) = (Arc::clone(self), record.id.clone());
            self.timers.after(delay, move || {
                engine.restart_by_policy(&id, generation, restarts)
            });
        }
    }

    /// Moby's order, which clients such as Compose wait on: a container that was asked to stop says `stop` and
    /// then `die`.
    fn announce_exit(&self, inner: &mut super::Inner<F>, record: &crate::state::ContainerRecord) {
        let stopping = inner
            .runtime
            .get_mut(&record.id)
            .is_some_and(|r| std::mem::take(&mut r.stopping));
        if stopping {
            self.emit_container(inner, record, "stop");
        }
        self.emit_container(inner, record, "die");
    }

    /// Whether `ticket` is the container's running first process; if so, what to wait on for its last output.
    /// An exit for a process no record names yet is kept, in the same look at the state: the start that made it
    /// has not recorded it (the process ended in its first milliseconds), and takes it when it does (a few at
    /// most: an exit of a run long gone has no start to take it). An exit of a process the record names but that
    /// is no longer running is a second report of it, and is dropped.
    ///
    /// One look, under one lock: with the check and the keeping apart, a start recorded between them made the
    /// exit look like a second report, and it was dropped; the container stayed "running" with nothing in it
    /// (`docker run --rm alpine echo hi`, 8 at a time: 1 to 13 in 10,000 waited for ever).
    #[allow(clippy::type_complexity)] // WHY: a pair in two options, used once
    fn current_process(
        &self,
        id: &str,
        ticket: Option<&StreamTicket>,
        code: i32,
        oom: bool,
    ) -> Option<Option<(Arc<super::Hub>, u64)>> {
        let mut inner = self.lock();
        let record = inner.store.containers.get(id);
        let recorded = record.and_then(|r| r.ticket.clone());
        let running = record.is_some_and(|r| matches!(r.phase, Phase::Running | Phase::Paused));
        let current = ticket.is_none_or(|t| recorded.as_deref() == Some(t.0.as_str()));
        if current && running {
            return Some(
                inner
                    .hubs
                    .get(id)
                    .cloned()
                    .zip(inner.runtime.get(id).map(|r| r.run)),
            );
        }
        if let Some(ticket) = ticket
            && !current
        {
            if inner.early_exits.len() >= 64 {
                inner.early_exits.clear();
            }
            inner.early_exits.insert(ticket.0.clone(), (code, oom));
        }
        None
    }

    /// The restart a policy asked for, unless the container was started, stopped or removed meanwhile.
    fn restart_by_policy(self: &Arc<Self>, id: &str, generation: u64, restarts: u32) {
        // What it needs may have gone to sleep while it was down. Not for a timer that has been overtaken.
        let came = self.came();
        let wanted = {
            let inner = self.lock();
            let same = inner
                .runtime
                .get(id)
                .is_some_and(|r| r.generation == generation);
            let down = inner.store.containers.get(id);
            same && down.is_some_and(|c| c.phase == Phase::Exited && !c.user_stopped)
        };
        let _kept = wanted.then(|| self.rouse_group(id, super::Trigger::Start, came));
        let lock = self.container_lock(id);
        let _one = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let mut inner = self.lock();
            let same = inner
                .runtime
                .get(id)
                .is_some_and(|r| r.generation == generation);
            let Some(mut record) = inner.store.containers.get(id).cloned() else {
                return;
            };
            let stopped = record.user_stopped || !came.holds(&inner);
            if !same || record.phase != Phase::Exited || stopped {
                return;
            }
            record.restart_count = restarts;
            super::written(
                inner.store.put_container(record, false),
                "a container's record",
            );
        }
        let _ = self.start_locked(id, true, came);
    }
}
