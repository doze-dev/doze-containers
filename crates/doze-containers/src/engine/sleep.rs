//! A container that sleeps while nothing uses it: frozen for a short while once idle, then stopped,
//! and started again by the next use. To Docker clients it is running throughout: a tool that saw it exit would
//! restart or remove it.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_policy::{
    SECOND, Service, ServiceAction, ServiceConfig, ServiceState, SleepRule,
};
use doze_containers_proto::control::Sleep;
use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::ending::{Ending, NotEnded};
use super::{Engine, host};
use crate::state::{ContainerRecord, Phase};
use crate::util::now_ms;

/// At most one event per container this often for a change of its use alone (its connections, its idle clock):
/// a web server taking requests one after another must not fill the event log. The last change waits and is told.
pub(crate) const USE_TOLD: Duration = Duration::from_secs(5);

/// What a client types into the container it is attached to ([`Engine::typed_into`]).
pub(crate) struct Typing<R, F: Fs> {
    reader: R,
    engine: Arc<Engine<F>>,
    id: String,
}

impl<R: std::io::Read, F: Fs> std::io::Read for Typing<R, F> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(into)
    }
}

impl<R, F: Fs> Drop for Typing<R, F> {
    fn drop(&mut self) {
        if let Some(runtime) = self.engine.lock().runtime.get_mut(&self.id) {
            runtime.typing = runtime.typing.saturating_sub(1);
        }
        self.engine.touch_service(&self.id);
    }
}

/// How a container is asked to sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// For being idle, by its own rule or by a client's (`container.sleep` with `if_unused`): not if something uses
    /// it by the time it would be stopped.
    IfUnused,
    /// By a client that wants it asleep (`container.sleep`): now, whatever uses it.
    Now,
}

/// A use of a container whose process is up: its idle time starts now. The policy may have counted it stopped
/// already (its timer ran out and the engine then left the container up: in use by then, or paused); a use
/// alone would leave it "starting" for ever, with no deadline, and the container up for good. Its process is
/// there, so it is awake.
fn used_now(service: &mut Service, now: u64) {
    let _ = service.activity(now);
    let _ = service.started(now);
}

/// Who uses a container right now, in the words a refused sleep is told in: a connection is being carried to it,
/// somebody who can type is attached to it, or a command somebody ran in it runs (the engine's own looks do not
/// count).
pub(super) fn user_of<F: Fs>(inner: &super::Inner<F>, id: &str) -> Option<&'static str> {
    let runtime = inner.runtime.get(id);
    if runtime.is_some_and(|r| r.carrying > 0) {
        return Some("a connection to it is open");
    }
    if runtime.is_some_and(|r| r.typing > 0) {
        return Some("a terminal is attached to it");
    }
    let mut execs = inner.execs.values();
    execs
        .any(|e| e.container == id && e.in_use())
        .then_some("a command run in it has not ended")
}

/// Why a container may not be put to sleep for being idle, if it may not: somebody uses it ([`user_of`]), or it is
/// still setting itself up (a database making its files on a fresh volume is not idle, whoever has or has not
/// connected yet). The one rule, for its own sleep policy and for a client's.
fn in_use<F: Fs>(inner: &super::Inner<F>, id: &str) -> Option<&'static str> {
    user_of(inner, id).or_else(|| {
        let runtime = inner.runtime.get(id)?;
        let sets_up = runtime.ready.may_set_up();
        sets_up.then_some("it is still setting itself up")
    })
}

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
        // A timer of an earlier run is not this run's.
        runtime.service_timer = None;
        runtime.frozen = false;
        drop(inner);
        self.schedule_service(id);
    }

    /// Sets the timer for `id`'s sleep policy, at the policy's next deadline. One timer per container, whoever
    /// asks and however often (every connection that ends asks): one that is already set to fire at or before
    /// the deadline is left to do it, since it sets the next when it fires. Without that, each ended connection
    /// left a timer that re-armed itself for as long as the container stayed up.
    pub(super) fn schedule_service(self: &Arc<Self>, id: &str) {
        let at = {
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return;
            };
            let Some(at) = runtime.service.as_ref().and_then(Service::deadline) else {
                return;
            };
            if runtime.service_timer.is_some_and(|set| set <= at) {
                return;
            }
            runtime.service_timer = Some(at);
            at
        };
        let engine = Arc::clone(self);
        let id = id.to_owned();
        let wait = Duration::from_millis(at.saturating_sub(now_ms()) + 1);
        self.timers.after(wait, move || {
            // A timer that was replaced by an earlier one, or whose run has ended, is not the one that is set.
            let ours = {
                let mut inner = engine.lock();
                let runtime = inner.runtime.get_mut(&id);
                let timer = runtime.map(|r| &mut r.service_timer);
                timer.is_some_and(|set| *set == Some(at) && set.take().is_some())
            };
            if ours {
                engine.service_tick(&id);
            }
        });
    }

    /// Looks at `id` again in `wait` milliseconds: it was due to sleep and a neighbour keeps it awake. One such
    /// timer at a time, so that a busy neighbour does not leave a chain of them behind.
    fn look_when_free(self: &Arc<Self>, id: &str, wait: u64) {
        let mut inner = self.lock();
        let Some(runtime) = inner.runtime.get_mut(id) else {
            return;
        };
        if std::mem::replace(&mut runtime.held, true) {
            return;
        }
        drop(inner);
        let (engine, id) = (Arc::clone(self), id.to_owned());
        self.timers.after(Duration::from_millis(wait), move || {
            if let Some(runtime) = engine.lock().runtime.get_mut(&id) {
                runtime.held = false;
            }
            engine.service_tick(&id);
        });
    }

    fn service_tick(self: &Arc<Self>, id: &str) {
        let lock = self.container_lock(id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.look_before_sleep(id);
        let (action, agent) = {
            let mut inner = self.lock();
            // In use right now (a connection being carried, an exec running, a start not over): that is activity,
            // whatever the clock says.
            let used = in_use(&inner, id).is_some();
            if let Some(runtime) = inner.runtime.get_mut(id).filter(|_| used)
                && let Some(service) = runtime.service.as_mut()
            {
                // Not a tick at all: a rule of "after 0 s" would otherwise send it to sleep under the connection.
                // And no timer: nothing is due while it is in use, and the end of that use (a connection's, a
                // session's, an exec's, a start's) starts the idle clock and sets the timer (`touch_service`). A database
                // behind a connection pool is in use for hours; looking twice a second cost a thread each time.
                let _ = service.activity(now_ms());
                runtime.used_when_due = true;
                return;
            }
            let now = now_ms();
            let due = inner
                .runtime
                .get(id)
                .and_then(|r| r.service.as_ref())
                .and_then(Service::deadline)
                .is_some_and(|at| at <= now);
            if due && let Some(until) = super::peers::held_until(&inner, id, now) {
                drop(inner);
                self.look_when_free(id, until.saturating_sub(now));
                return;
            }
            let action = inner
                .runtime
                .get_mut(id)
                .and_then(|r| r.service.as_mut())
                .and_then(|s| s.tick(now));
            (action, inner.agent.clone())
        };
        let Some(agent) = agent else {
            return;
        };
        match action {
            // One that binds a folder replaced on the Mac is not kept as it is: its wake is a start, with the new one.
            Some(ServiceAction::Freeze) if !self.has_replaced(id) => {
                self.freeze_idle(id, &agent);
                self.schedule_service(id);
            }
            Some(ServiceAction::Freeze | ServiceAction::Stop) => {
                let _ = self.put_to_sleep(id, &agent, Asked::IfUnused);
                // Left awake for a use that came meanwhile: its idle time runs again.
                self.schedule_service(id);
            }
            _ => self.schedule_service(id),
        }
    }

    /// Freezes a container the policy found idle. From here until it is used (thawed at once) or put to sleep it
    /// reads `dozing` to control clients, who are told with a `container` event; Docker clients see `running`.
    /// A freeze the agent refuses changes nothing: it stays `running`, and the policy stops it when it would.
    pub(crate) fn freeze_idle(&self, id: &str, agent: &Arc<dyn crate::agent::Agent>) {
        let frozen = agent
            .call(Op::Freeze {
                container: id.to_owned(),
            })
            .is_ok();
        let mut inner = self.lock();
        // The tick decided under the lock and the agent froze outside it. A connection accepted in between saw
        // "not frozen" and thawed nothing: it would talk to a frozen process until some other use came. It is
        // counted by now, so the freeze is taken back at once. One accepted after this reads `frozen` and thaws.
        // So is one that came to a neighbour: nothing counts it here, but it told the policy, which is then no longer
        // where the tick left it. Missed, a database stayed frozen while the app woken beside it connected: the kernel
        // takes the connection and nobody answers it.
        let in_use = in_use(&inner, id).is_some();
        let Some(runtime) = inner.runtime.get_mut(id) else {
            return;
        };
        let service = runtime.service.as_ref();
        let used = in_use || service.is_some_and(|s| s.state() != ServiceState::Frozen);
        if frozen && used {
            if let Some(service) = runtime.service.as_mut() {
                let _ = service.activity(now_ms());
            }
            drop(inner);
            let thawed = agent.call(Op::Thaw {
                container: id.to_owned(),
            });
            if thawed.is_err()
                && let Some(runtime) = self.lock().runtime.get_mut(id)
            {
                // Still frozen, for all that is known: it reads so, and the next use thaws it.
                runtime.frozen = true;
            }
            return;
        }
        runtime.frozen = frozen;
        if frozen {
            self.emit(
                &mut inner,
                crate::state::What::Container { id: id.to_owned() },
                None,
            );
            self.changed.notify_all();
        }
    }

    /// `container.sleep`: a running container put to sleep now, as its rule would once it was idle, whatever its
    /// rule (a client that decides when its containers sleep, doze's stack daemon, makes them with `never`). It
    /// then reads `asleep`, keeps its ports, and wakes on its next use, as any sleeper does.
    ///
    /// # Errors
    /// `unchanged` if it is asleep already; `conflict` if it does not run (made, exited, or paused by its user);
    /// the agent's fault if its process could not be asked to end.
    pub fn sleep_now(self: &Arc<Self>, name: &str) -> Result<ContainerRecord, Fault> {
        self.sleep_asked(name, Asked::Now)
    }

    /// [`Engine::sleep_now`] for a client that found the container idle: only if nothing uses it, by the rule this
    /// engine's own sleep policy goes by.
    ///
    /// # Errors
    /// As [`Engine::sleep_now`]; `in-use` if something uses it, with what: it is left as it is.
    pub fn sleep_if_unused(self: &Arc<Self>, name: &str) -> Result<ContainerRecord, Fault> {
        self.sleep_asked(name, Asked::IfUnused)
    }

    fn sleep_asked(self: &Arc<Self>, name: &str, asked: Asked) -> Result<ContainerRecord, Fault> {
        let id = self.resolve(name)?;
        let lock = self.container_lock(&id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let record = self.inspect(&id)?;
        if record.asleep {
            return Err(Fault::new(
                ErrorCode::Unchanged,
                "the container is asleep already",
            ));
        }
        let agent = self.lock().agent.clone();
        let (Phase::Running, Some(agent)) = (record.phase, agent) else {
            return Err(Fault::new(
                ErrorCode::Conflict,
                "the container is not running",
            ));
        };
        self.put_to_sleep(&id, &agent, asked)?;
        self.inspect(&id)
    }

    /// Stops a container so that its next use wakes it: it is marked asleep first, so its exit is not an exit to
    /// anyone. For being idle ([`Asked::IfUnused`]) not when it is in use by then (`in-use`): that was decided before
    /// the agent was asked what the container holds, and a connection accepted meanwhile would be dialled into a
    /// process that is then told to end. A client that wants it asleep ([`Engine::sleep_now`]) is obeyed.
    pub(crate) fn put_to_sleep(
        self: &Arc<Self>,
        id: &str,
        agent: &Arc<dyn crate::agent::Agent>,
        asked: Asked,
    ) -> Result<(), Fault> {
        let record = self.inspect(id)?;
        if record.phase != Phase::Running || record.asleep {
            return Ok(());
        }
        // What it holds now is what sleeping it gives back (`doze top`'s saving line): one `stats` of the agent,
        // taken before the process is asked to end.
        let held = match agent.call(Op::Stats) {
            Ok(Answer::Stats(all)) => all
                .iter()
                .find(|s| s.container == id)
                .map(|s| s.memory_bytes),
            _ => None,
        };
        // On the record as it is now: a process that ended by itself while the agent was asked has had its exit
        // written, and is not put to sleep over it. And in the same hold of the lock as the look at what uses
        // it: a connection accepted between that look and the record would be carried into a process that is
        // then told to end.
        let mut used = None;
        let slept = self.change_seeing(id, true, |inner, record| {
            if record.phase != Phase::Running || record.asleep {
                return false;
            }
            if asked == Asked::IfUnused {
                let wanted = inner.runtime.get(id).is_some_and(|r| r.wanted > 0);
                used = in_use(inner, id)
                    .or(wanted.then_some("a container it shares a network with is being woken"));
            }
            if used.is_some() {
                if let Some(service) = inner.runtime.get_mut(id).and_then(|r| r.service.as_mut()) {
                    used_now(service, now_ms());
                }
                return false;
            }
            record.last_memory_bytes = held.or(record.last_memory_bytes);
            record.asleep = true;
            record.slept_ms = Some(now_ms());
            if let Some(runtime) = inner.runtime.get_mut(id) {
                record.bound.clone_from(&runtime.bound);
                runtime.returning = Some(super::peers::Returning::of(runtime));
                runtime.frozen = false;
            } else {
                record.bound.clear();
            }
            true
        })?;
        if let Some(why) = used {
            return Err(Fault::new(ErrorCode::InUse, why));
        }
        let Some(record) = slept else {
            return Ok(());
        };
        {
            let mut inner = self.lock();
            self.emit_container(&mut inner, &record, "sleep");
        }
        self.end_sleeper(agent, &record).map_err(|why| {
            // One that is dying does sleep, once its exit comes: that is no crash, and its next use waits for it.
            if matches!(why, NotEnded::Refused(_)) {
                self.did_not_sleep(id, agent);
            }
            why.into()
        })
    }

    /// Its process could not be killed: it runs still, and its record says so again. If the VM has gone the process has
    /// too, and it does sleep.
    fn did_not_sleep(self: &Arc<Self>, id: &str, agent: &Arc<dyn crate::agent::Agent>) {
        let awake = self.change_seeing(id, true, |inner, record| {
            let same = inner.agent.as_ref().is_some_and(|a| Arc::ptr_eq(a, agent));
            let runtime = inner.runtime.get_mut(id).filter(|r| r.ticket.is_some());
            let Some(runtime) = runtime.filter(|_| same && record.asleep) else {
                return false;
            };
            runtime.returning = None;
            record.asleep = false;
            record.slept_ms = None;
            true
        });
        if let Ok(Some(record)) = awake {
            self.emit_container(&mut self.lock(), &record, "wake");
            self.touch_service(id);
        }
    }

    /// Ends the process of a container whose record says asleep already; nothing if it has ended.
    pub(super) fn end_sleeper(
        &self,
        agent: &Arc<dyn crate::agent::Agent>,
        record: &ContainerRecord,
    ) -> Result<(), NotEnded> {
        // By its ticket: its record says nothing of it.
        let ended = |inner: &super::Inner<F>, record: &ContainerRecord| {
            let runtime = inner.runtime.get(&record.id);
            runtime.is_none_or(|r| r.ticket.is_none())
        };
        if matches!(
            self.wait_until(&record.id, Duration::ZERO, ended),
            Some((_, false))
        ) {
            self.end(agent, record, None, Ending::Sleep, ended)?;
        }
        Ok(())
    }

    /// A container's use changed (a connection came or went, its idle clock started again): everyone listening is
    /// told with a `container` event, at most once per [`USE_TOLD`]; a change within that is told when it is up.
    pub(crate) fn tell_use(self: &Arc<Self>, id: &str) {
        let mut inner = self.lock();
        let Some(runtime) = inner.runtime.get_mut(id) else {
            return;
        };
        if let Some(wait) = runtime
            .use_told
            .and_then(|at| USE_TOLD.checked_sub(at.elapsed()))
        {
            if !std::mem::replace(&mut runtime.use_pending, true) {
                let (engine, id) = (Arc::clone(self), id.to_owned());
                self.timers.after(wait, move || {
                    if let Some(r) = engine.lock().runtime.get_mut(&id) {
                        (r.use_pending, r.use_told) = (false, None);
                    }
                    engine.tell_use(&id);
                });
            }
            return;
        }
        runtime.use_told = Some(std::time::Instant::now());
        self.emit(
            &mut inner,
            crate::state::What::Container { id: id.to_owned() },
            None,
        );
    }

    /// `reader` as the input of a client attached to `id`, which is a use of the container until the client's input
    /// ends or it detaches: somebody may be reading what they are about to answer. Not for one that only watches the
    /// output (`docker compose up` does that to every container it started, for as long as it runs).
    pub(crate) fn typed_into<R>(self: &Arc<Self>, id: &str, reader: R) -> Typing<R, F> {
        {
            // One not started yet too: `docker run -it` attaches before it starts it.
            let mut inner = self.lock();
            if inner.store.containers.contains_key(id) {
                let runtime = inner.runtime.entry(id.to_owned()).or_default();
                runtime.typing = runtime.typing.saturating_add(1);
            }
        }
        self.tell_use(id);
        Typing {
            reader,
            engine: Arc::clone(self),
            id: id.to_owned(),
        }
    }

    /// A use of a running container has ended: its idle clock starts from now.
    pub(crate) fn touch_service(self: &Arc<Self>, id: &str) {
        if let Some(runtime) = self.lock().runtime.get_mut(id) {
            runtime.used_when_due = false;
            if let Some(service) = runtime.service.as_mut() {
                used_now(service, now_ms());
            }
        }
        self.tell_use(id);
        self.schedule_service(id);
    }

    /// An exec in a container has ended. If the sleep policy's timer found the container in use and stood down,
    /// its idle time starts now and the timer is set again; otherwise nothing changes: an exec that began and
    /// ended between two looks of the timer is not use.
    pub(crate) fn exec_ended(self: &Arc<Self>, id: &str) {
        {
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return;
            };
            if !std::mem::take(&mut runtime.used_when_due) {
                return;
            }
            if let Some(service) = runtime.service.as_mut() {
                used_now(service, now_ms());
            }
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

    /// Waits on the engine's condition until `done`, however long that is. Whatever makes `done` true must tell
    /// the condition ([`Engine::wake_waiters`], or any change of state that does).
    pub(crate) fn wait_while_not(&self, done: impl Fn(&super::Inner<F>) -> bool) {
        let inner = self.lock();
        drop(
            self.changed
                .wait_while(inner, |i| !done(i))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    /// Wakes everything that waits on the engine's condition, for a change that is not in the engine's state.
    pub(crate) fn wake_waiters(&self) {
        // Under the lock, so that a waiter between its check and its sleep is not missed.
        let _inner = self.lock();
        self.changed.notify_all();
    }

    /// The container is stopped or removed while its process may still be dying: it lets go of the VM here, and its exit,
    /// which finds no such run any more, does not.
    pub(super) fn done_with_process(inner: &mut super::Inner<F>, id: &str) {
        let runtime = inner.runtime.get_mut(id);
        if runtime.is_some_and(|r| r.ticket.take().is_some()) {
            inner.vm.let_go(now_ms());
        }
    }

    /// `stop` of a container that sleeps: nothing runs, so it only has to be called stopped.
    pub(crate) fn stop_sleeper(
        self: &Arc<Self>,
        mut record: ContainerRecord,
        by: Option<String>,
    ) -> Result<ContainerRecord, Fault> {
        self.close_ports(&record.id);
        // Whoever follows its log waits for a process that will not come.
        if let Ok(log) = self.logs.of(&record.id) {
            log.nudge();
        }
        record.stopped_by = by;
        record.asleep = false;
        record.slept_ms = None;
        record.phase = Phase::Exited;
        record.user_stopped = true;
        record.exit_code = Some(0);
        record.finished_ms = Some(now_ms());
        let mut inner = self.lock();
        Self::done_with_process(&mut inner, &record.id);
        if let Some(runtime) = inner.runtime.get_mut(&record.id) {
            runtime.returning = None;
        }
        inner
            .store
            .put_container(record.clone(), true)
            .map_err(host)?;
        self.emit_container(&mut inner, &record, "die");
        self.emit_container(&mut inner, &record, "stop");
        drop(inner);
        self.schedule_vm_tick();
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

    /// How long until [`Engine::may_exit`] could first be true, for the daemon's main thread to sleep that long:
    /// what is left of the idle time if nothing is in use now, the whole of it if something is (it starts again
    /// once that ends). `None` with no idle exit.
    #[must_use]
    pub fn idle_exit_in(&self) -> Option<std::time::Duration> {
        let idle = self.config.idle_exit_ms?;
        let inner = self.lock();
        let quiet = inner.busy == 0 && inner.vm.holds() == 0 && inner.listeners.is_empty();
        let left = if quiet {
            idle.saturating_sub(now_ms().saturating_sub(inner.last_use_ms))
        } else {
            idle
        };
        Some(std::time::Duration::from_millis(left.max(100)))
    }

    /// Whether a client is connected or something is in flight or running right now.
    #[must_use]
    pub fn in_use(&self) -> bool {
        let inner = self.lock();
        inner.busy > 0 || inner.vm.holds() > 0
    }
}
