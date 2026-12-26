//! A use of a container that may be asleep: what it does in each phase, the wake of a sleeper (its `waking`
//! phase, its `wake` event with what woke it, and the last wake kept for a client that connects later), and the
//! stages a timed start went through.

use std::sync::{Arc, PoisonError};
use std::time::Instant;

use doze_containers_proto::control::ContainerPhase;
use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Engine, host};
use crate::state::{ContainerRecord, WakeRecord, What};
use crate::util::now_ms;

mod parts;

pub(crate) use parts::VmWoke;
pub use parts::{CONTAINER, ENGINE};

/// When a use came. Its wait is counted from here, before its neighbours are woken; and a use that came before the engine
/// was asked to stop wakes nothing after that: it would boot the VM again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Came {
    at: Instant,
    /// [`super::Inner::stops`] then.
    stops: u64,
}

impl Came {
    /// Whether the engine has not been asked to stop since.
    pub(super) fn holds<F: Fs>(self, inner: &super::Inner<F>) -> bool {
        inner.stops == self.stops
    }
}

/// What used a container. For a sleeping one it is what woke it, and the `wake` event's cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// A connection to one of its published TCP ports: the port on the host.
    Connection {
        /// The host port.
        port: u16,
    },
    /// A datagram to one of its published UDP ports: the port on the host.
    Datagram {
        /// The host port.
        port: u16,
    },
    /// `exec`: a command run inside it. With a terminal attached it is a person's shell; without one it is a
    /// command (a health check, a script), and the two are told apart by the cause.
    Exec {
        /// Whether the exec has a terminal.
        tty: bool,
    },
    /// `start` of a container that sleeps.
    Start,
    /// `attach`.
    Attach,
}

impl Trigger {
    /// The cause as the `wake` event carries it. These six forms are the contract with clients, which turn
    /// them into their own words: `published port 5432`, `published port 5353/udp`, `exec`, `exec tty`, `start`,
    /// `attach`.
    #[must_use]
    pub fn cause(self) -> String {
        match self {
            Self::Connection { port } => format!("published port {port}"),
            Self::Datagram { port } => format!("published port {port}/udp"),
            Self::Exec { tty: false } => "exec".to_owned(),
            Self::Exec { tty: true } => "exec tty".to_owned(),
            Self::Start => "start".to_owned(),
            Self::Attach => "attach".to_owned(),
        }
    }
}

/// What a use does to a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Roused {
    /// It sleeps: it is woken. It reads `waking` until its process runs; the wake is counted and announced.
    Wake,
    /// It is being woken by an earlier use: this one waits for that wake. Not counted, not announced again.
    Join,
    /// It runs: its idle clock starts again.
    Touch,
    /// It is frozen before sleep (`dozing`): it is thawed at once, and its idle clock starts again. It still held
    /// its memory, so this is not a wake: nothing is counted and no `wake` is announced.
    Thaw,
    /// It was never started, or has exited: nothing sleeps, so nothing is woken. What the use then does is its
    /// caller's rule (a `start` starts it, an `exec` is refused, a published port has no listener).
    Pass,
}

/// The table: what a use of a container in `phase` does, whatever the use is. The trigger decides only what a
/// wake says woke it; it is an argument so that the table is stated, and tested, over every pair.
#[must_use]
pub fn roused(phase: ContainerPhase, _by: Trigger) -> Roused {
    match phase {
        ContainerPhase::Asleep => Roused::Wake,
        ContainerPhase::Waking => Roused::Join,
        ContainerPhase::Running => Roused::Touch,
        ContainerPhase::Dozing => Roused::Thaw,
        ContainerPhase::Created | ContainerPhase::Exited => Roused::Pass,
    }
}

/// A container's phase as the control protocol names it: `waking` is a sleeper whose wake is under way, and
/// `dozing` a running one the sleep policy has frozen and not yet put to sleep (`frozen`). A container the user
/// paused reads `running`, as before: that freeze is theirs, and no connection ends it.
#[must_use]
pub fn phase_of(record: &ContainerRecord, waking: bool, frozen: bool) -> ContainerPhase {
    use crate::state::Phase;
    match (record.phase, record.asleep) {
        (_, true) if waking => ContainerPhase::Waking,
        (_, true) => ContainerPhase::Asleep,
        (Phase::Created, _) => ContainerPhase::Created,
        (Phase::Running, _) if frozen => ContainerPhase::Dozing,
        (Phase::Running | Phase::Paused, _) => ContainerPhase::Running,
        (Phase::Exited, _) => ContainerPhase::Exited,
    }
}

/// The VM's wake as Docker's `/events` reports it: a `daemon` event with the wake's numbers as attributes.
pub(super) fn daemon_wake(wake: &WakeRecord) -> crate::state::DockerEvent {
    let stages: Vec<String> = wake
        .stages
        .iter()
        .map(|(n, ms)| format!("{n}: {ms} ms"))
        .collect();
    crate::state::DockerEvent {
        kind: "daemon".into(),
        action: "wake".into(),
        id: "doze-containers".into(),
        attributes: [
            ("cause".to_owned(), wake.cause.clone()),
            ("tookMs".to_owned(), wake.took_ms.to_string()),
            ("name".to_owned(), "doze-containers".to_owned()),
            ("stages".to_owned(), stages.join("; ")),
        ]
        .into(),
    }
}

/// What a use is told that came before the engine was asked to stop, and is still to be served.
pub(super) fn stopped_since() -> Fault {
    super::fault(
        ErrorCode::Conflict,
        "the engine was asked to stop meanwhile",
    )
}

impl<F: Fs> Engine<F> {
    /// A use of a container: one that sleeps is woken, one frozen by the sleep policy is thawed, and the idle
    /// clock starts again ([`roused`]). Called by everything a client does to a container that needs it running.
    ///
    /// # Errors
    /// What waking it refuses.
    pub fn rouse(self: &Arc<Self>, id: &str, by: Trigger) -> Result<(), Fault> {
        self.rouse_since(id, by, self.came())
    }

    /// A use that comes now.
    pub(crate) fn came(&self) -> Came {
        Came {
            at: self.clock.now(),
            stops: self.lock().stops,
        }
    }

    /// [`Engine::rouse`] for a use that came before: one that asks more than once is still one use.
    pub(super) fn rouse_since(
        self: &Arc<Self>,
        id: &str,
        by: Trigger,
        came: Came,
    ) -> Result<(), Fault> {
        let _kept = self.rouse_group(id, by, came);
        self.rouse_alone(id, by, came)
    }

    /// [`Engine::rouse`] without the rest of its group: the engine's own use (a health probe), which must not
    /// keep or wake anyone's neighbours.
    pub(crate) fn rouse_alone(
        self: &Arc<Self>,
        id: &str,
        by: Trigger,
        came: Came,
    ) -> Result<(), Fault> {
        let phase = {
            let inner = self.lock();
            if !came.holds(&inner) {
                return Err(stopped_since());
            }
            let Some(record) = inner.store.containers.get(id) else {
                return Ok(());
            };
            let runtime = inner.runtime.get(id);
            let waking = runtime.is_some_and(|r| r.waking.is_some());
            phase_of(record, waking, runtime.is_some_and(|r| r.frozen))
        };
        match roused(phase, by) {
            Roused::Pass => Ok(()),
            // A use that joins a wake waits on the container's lock, and finds it awake.
            Roused::Wake | Roused::Join => {
                match self.wake_sleeper(id, by, came, &|inner| came.holds(inner))? {
                    true => Ok(()),
                    false => Err(stopped_since()),
                }
            }
            Roused::Touch | Roused::Thaw => self.touch_running(id),
        }
    }

    pub(super) fn touch_running(self: &Arc<Self>, id: &str) -> Result<(), Fault> {
        let (frozen, agent) = {
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return Ok(());
            };
            if let Some(service) = runtime.service.as_mut() {
                let _ = service.activity(now_ms());
                let _ = service.started(now_ms());
            }
            (std::mem::take(&mut runtime.frozen), inner.agent.clone())
        };
        if let (true, Some(agent)) = (frozen, agent) {
            let thawed = agent.call(Op::Thaw {
                container: id.to_owned(),
            });
            let mut inner = self.lock();
            if let Err(why) = thawed {
                // Still frozen, for all that is known: it reads so, and this use is refused. Nothing thaws it
                // again but the next use.
                if let Some(runtime) = inner.runtime.get_mut(id) {
                    runtime.frozen = true;
                }
                return Err(why);
            }
            // It reads `running` again: everyone listening is told.
            self.emit(&mut inner, What::Container { id: id.to_owned() }, None);
            self.changed.notify_all();
        }
        self.schedule_service(id);
        Ok(())
    }

    /// Says that a sleeper's wake has begun (`Some`, with its cause) or ended without it waking (`None`), and
    /// tells everyone listening: the container reads `waking` in between.
    fn set_waking(&self, inner: &mut super::Inner<F>, id: &str, cause: Option<&str>) {
        inner.runtime.entry(id.to_owned()).or_default().waking = cause.map(str::to_owned);
        self.emit(inner, What::Container { id: id.to_owned() }, None);
        self.changed.notify_all();
    }

    /// Wakes a sleeper for a use that `came` before the container's lock is waited for, if `still` holds once that is had:
    /// whether it did.
    pub(super) fn wake_sleeper(
        self: &Arc<Self>,
        id: &str,
        by: Trigger,
        came: Came,
        still: &dyn Fn(&super::Inner<F>) -> bool,
    ) -> Result<bool, Fault> {
        let lock = self.container_lock(id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let asleep = self.inspect(id)?.asleep;
        let cause = by.cause();
        {
            // In one hold of the lock: an engine that is asked to stop waits for what is marked, and nothing is after.
            let mut inner = self.lock();
            if !still(&inner) {
                return Ok(false);
            }
            if asleep {
                self.set_waking(&mut inner, id, Some(&cause));
            }
        }
        if !asleep {
            // Woken by another use, or left up by a sleep that found it wanted: frozen still, then.
            return self.touch_running(id).map(|()| true);
        }
        // If the VM sleeps too, its wake has the same cause.
        self.because(format!("{cause} of {}", id.get(..12).unwrap_or(id)));
        let timed = self.time_stages("wake");
        let started = self.start_locked(id, true, came);
        let stages = std::mem::take(&mut self.lock().start_stages);
        let record = match started {
            Ok(record) => record,
            Err(why) => {
                if timed {
                    self.stages
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clear();
                }
                self.set_waking(&mut self.lock(), id, None);
                return Err(why);
            }
        };
        self.sleeper_woke(id, by, came.at, record.wakes, stages)
            .map(|()| true)
    }

    /// A sleeper's process runs: its wake is counted, kept and announced, as the whole wait the caller had and
    /// its parts ([`parts::whole`]).
    fn sleeper_woke(
        &self,
        id: &str,
        by: Trigger,
        began: Instant,
        wakes: u32,
        stages: Vec<(String, u64)>,
    ) -> Result<(), Fault> {
        let took_ms = super::clock::millis(began, self.clock.now());
        let mut inner = self.lock();
        let whole = parts::whole(inner.vm_woke.as_ref(), began, took_ms, stages);
        let wake = WakeRecord {
            cause: by.cause(),
            took_ms,
            stages: whole.stages,
            at_ms: now_ms(),
            client: crate::asker::client(),
        };
        if whole.from_asleep && matches!(by, Trigger::Connection { .. }) {
            // What a first connection waits with everything asleep, on this machine (`connect_wakes_in_ms`).
            inner.calibration.connected(took_ms);
        }
        if let Some(runtime) = inner.runtime.get_mut(id) {
            runtime.waking = None;
        }
        // Not flushed: a count and a time for a person (`doze top`), and the start just wrote the record.
        let counted = match inner.store.containers.get(id).cloned() {
            Some(stored) => ContainerRecord {
                wakes: wakes.saturating_add(1),
                slept_ms: None,
                last_wake: Some(wake.clone()),
                ..stored
            },
            None => return Ok(()),
        };
        inner
            .store
            .put_container(counted.clone(), false)
            .map_err(host)?;
        self.emit_container(&mut inner, &counted, "wake");
        self.emit(&mut inner, wake.clone().told(Some(id.to_owned())), None);
        if whole.engine_ms.is_some() {
            // The VM slept too. Its own wake was announced when it was ready; the engine's last wake is from
            // here this whole wait, so that `engine.status` and the container say one figure for one event.
            let of = id.get(..12).unwrap_or(id);
            inner.calibration.last_wake = Some(WakeRecord {
                cause: format!("{} of {of}", wake.cause),
                ..wake
            });
            self.save_calibration(&inner);
            self.emit(&mut inner, What::Engine, None);
        }
        Ok(())
    }

    /// Begins the timing of a start's stages if none is being timed (a wake of the VM begins its own): whether
    /// it began one.
    pub(super) fn time_stages(&self, first: &'static str) -> bool {
        let mut stages = self.stages.lock().unwrap_or_else(PoisonError::into_inner);
        let begins = stages.is_empty();
        if begins {
            stages.push((first, self.clock.now()));
        }
        begins
    }

    /// Ends the timing of a start: its stages, each with the milliseconds it took, go to the daemon's log and
    /// are kept for the wake that caused the start, if one did.
    #[allow(clippy::print_stderr)] // WHY: the daemon's log is its standard error
    pub(super) fn log_stages(&self) {
        let marks =
            std::mem::take(&mut *self.stages.lock().unwrap_or_else(PoisonError::into_inner));
        let mut line = String::new();
        let mut stages = Vec::new();
        for pair in marks.windows(2) {
            if let [(_, before), (name, at)] = pair {
                let took = at.duration_since(*before);
                line.push_str(&format!("{name} {:.1} ms; ", took.as_secs_f64() * 1000.0));
                stages.push((
                    (*name).to_owned(),
                    u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
                ));
            }
        }
        if !line.is_empty() {
            eprintln!("cold start stages: {line}");
        }
        self.lock().start_stages = stages;
    }

    /// The VM's last wake, as this engine recorded it (kept across daemons): what woke it, how long it took,
    /// where the time went, and when. For a client that connects after the event.
    #[must_use]
    pub fn last_wake(&self) -> Option<WakeRecord> {
        self.lock().calibration.last_wake.clone()
    }
}

#[cfg(test)]
mod tests {
    use doze_containers_proto::control::ContainerPhase as P;

    use super::{Roused, Trigger, roused};

    pub(crate) const TRIGGERS: [Trigger; 6] = [
        Trigger::Connection { port: 5432 },
        Trigger::Datagram { port: 5353 },
        Trigger::Exec { tty: false },
        Trigger::Exec { tty: true },
        Trigger::Start,
        Trigger::Attach,
    ];

    /// Every (phase, trigger) pair, written out: the phase alone decides, and no use is refused or dropped.
    #[test]
    fn the_table_of_what_a_use_does_in_each_phase() {
        let table = [
            (P::Created, [Roused::Pass; 6]),
            (P::Running, [Roused::Touch; 6]),
            (P::Asleep, [Roused::Wake; 6]),
            (P::Waking, [Roused::Join; 6]),
            (P::Exited, [Roused::Pass; 6]),
            (P::Dozing, [Roused::Thaw; 6]),
        ];
        for (phase, row) in table {
            for (by, expected) in TRIGGERS.into_iter().zip(row) {
                assert_eq!(roused(phase, by), expected, "{phase:?} met by {by:?}");
            }
        }
    }

    #[test]
    fn the_causes_are_the_six_forms_clients_read() {
        let causes: Vec<String> = TRIGGERS.into_iter().map(Trigger::cause).collect();
        assert_eq!(
            causes,
            [
                "published port 5432",
                "published port 5353/udp",
                "exec",
                "exec tty",
                "start",
                "attach"
            ]
        );
    }
}
