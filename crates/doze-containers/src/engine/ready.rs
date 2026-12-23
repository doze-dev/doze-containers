//! When a running container is ready, and its probing on the way there. The machine that says when a probe is due is
//! `doze-containers-policy`'s [`Readiness`]; this file feeds it.
//!
//! - What is probed ([`By`]) comes from the container's labels (`dev.doze.ready`, `dev.doze.ready-within`). One that
//!   names no probe is ready once one of the TCP ports it publishes listens inside it. A health check is a probe only when
//!   it is asked for (`health`), whoever owns the container: an image whose check is broken must not stop it.
//! - Every probe is made from inside the VM: the agent reads which ports listen, runs the command, connects to the
//!   container's own address. Never through a published port's listener, which accepts before the program does.
//! - Probes are made only while a run is starting, one at a time, each set by the one before it. A run that is ready,
//!   late or over has no timer. A connection to one that is late asks for one more look ([`Engine::look_again`]), so
//!   that a program that took longer than its bound is still found.
//! - The outcome is a fact of the run, told as a `container` event and in the views ([`Engine::ready_view`]); a client
//!   waits for it with `container.ready` ([`Engine::wait_ready`]).
//!
//! What a connection waits for ([`Engine::hold_for`]): of a container that names no probe, its own port, so that one
//! that listens is carried to at once while the rest still starts. Of one that names a probe, that probe first: it
//! was named because listening is not enough (Postgres accepts, and answers "the database system is starting up").

use std::sync::Arc;
use std::time::Duration;

use doze_containers_policy::{Millis, READY_WITHIN, ReadyAction};
use doze_containers_proto::control::{ReadyProbe, ReadyState, ReadyView, parse_ready_within};
use doze_containers_proto::guest::{LISTENERS_FEATURE, LISTENING_FEATURE};
use doze_containers_proto::{ErrorCode, Fault, labels};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, HealthConfig, Protocol};

use super::listening::Heard;
use super::{Engine, Inner, fault};
use crate::agent::Agent;
use crate::logs::{Position, records};
use crate::state::{ContainerRecord, Phase, What};
use crate::util::now_ms;

mod http;
mod run;

use http::look_http;
pub(crate) use run::Run;
use run::{By, CLOCK_FROM, clock, listens, plain};

/// The most one command may take to answer. One that takes longer is killed and counts as a miss.
const RUN_MOST: Duration = Duration::from_secs(10);
/// How much of a command's last line is said.
const SAID_MOST: usize = 160;

/// The probe a request names, checked: its labels read, and what they lean on there.
///
/// # Errors
/// `invalid`, with what is wrong with the label.
pub(super) fn labelled(
    request: &ContainerRequest,
    health: bool,
) -> Result<(Option<ReadyProbe>, Option<Millis>), Fault> {
    let invalid = |why: String| fault(ErrorCode::Invalid, why);
    let label = |name: &str| request.labels.get(name);
    let probe = label(labels::READY)
        .map(|said| ReadyProbe::parse(said))
        .transpose()
        .map_err(invalid)?;
    let within = label(labels::READY_WITHIN)
        .map(|said| parse_ready_within(said))
        .transpose()
        .map_err(invalid)?;
    match &probe {
        Some(ReadyProbe::Health) if !health => Err(invalid(format!(
            "the label {}=health needs a health check, and neither the image nor the request has one",
            labels::READY
        ))),
        Some(ReadyProbe::Http { port: None, path })
            if !request.ports.iter().any(|p| p.protocol == Protocol::Tcp) =>
        {
            Err(invalid(format!(
                "the label {}=http:{path} names no port and the container publishes none: http:PORT{path}",
                labels::READY
            )))
        }
        _ => Ok((probe, within)),
    }
}

/// The TCP ports of the container that are published, lowest first.
fn published_tcp<F: Fs>(inner: &Inner<F>, id: &str) -> Vec<u16> {
    let published = &inner.store.net.state.published;
    let mut ports: Vec<u16> = published
        .iter()
        .filter(|p| p.container == id && p.protocol == Protocol::Tcp)
        .map(|p| p.container_port)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

impl super::Runtime {
    /// Whether a connection to the published port `p` would be taken now, whatever the container's other ports do:
    /// `p` is heard to listen, and a probe the container names is not still waited for. Where nothing can say whether
    /// it listens (UDP, an older agent) it is taken for listening once the run is no longer starting.
    pub(super) fn accepts(&self, p: &doze_runspec::net::Published) -> bool {
        let starting = self.ready.is_starting();
        if self.ready.is_off() || self.ready.waits_for_probe() {
            return false;
        }
        match &self.listening {
            Some((heard, _)) if p.protocol == Protocol::Tcp => listens(p.container_port, heard),
            _ => !starting,
        }
    }

    /// How long `port` may still take to listen, in milliseconds; 0 when it is known to be open, and when the program
    /// has settled for the loopback alone, where no connection reaches it.
    fn port_left(&self, port: u16) -> Millis {
        if self.alone.for_good(port) {
            return 0;
        }
        let heard = self.listening.as_ref().map(|(heard, _)| heard);
        let open = heard.is_some_and(|h| h.open.contains(&port));
        if open { 0 } else { self.ready.bound_left() }
    }
}

/// Whether the agent says what a container listens on.
fn says_ports(agent: &dyn Agent) -> bool {
    let features = agent.capabilities().features;
    features
        .iter()
        .any(|f| f == LISTENERS_FEATURE || f == LISTENING_FEATURE)
}

impl<F: Fs> Engine<F> {
    /// The readiness of a run this daemon has just started. Asked for before its output is carried, so that all of
    /// it is the log probe's.
    pub(super) fn ready_started(
        &self,
        agent: &dyn Agent,
        record: &ContainerRecord,
        health: Option<&HealthConfig>,
    ) -> Run {
        let from = self.logs.of(&record.id).and_then(|log| log.end());
        let (by, within) = self.ready_by(agent, record, health, (from.unwrap_or_default(), 0));
        Run::begun(by, (within, self.config.setting_up_ms), 0, true)
    }

    /// The readiness of a run an earlier daemon started: probed again, since what that daemon knew went with it.
    /// Its log is read from the oldest line of this run still kept; past its bound, a line that may have been
    /// dropped since is not waited for.
    pub(super) fn ready_adopted(
        &self,
        agent: &dyn Agent,
        record: &ContainerRecord,
        health: Option<&HealthConfig>,
    ) -> Run {
        let started = record.started_ms.unwrap_or_else(now_ms);
        let from = self.logs.of(&record.id).map(|log| log.start());
        let since = started.saturating_sub(1000).saturating_mul(1_000_000);
        let (by, within) = self.ready_by(agent, record, health, (from.unwrap_or_default(), since));
        let ago = now_ms().saturating_sub(started);
        let by = match by {
            By::Log { .. } if ago > within => By::Running,
            by => by,
        };
        let ago = ago.min(CLOCK_FROM);
        Run::begun(by, (within, self.config.setting_up_ms), ago, false)
    }

    fn ready_by(
        &self,
        agent: &dyn Agent,
        record: &ContainerRecord,
        health: Option<&HealthConfig>,
        (from, since): (Position, u64),
    ) -> (By, Millis) {
        // The labels were checked when it was created.
        let (probe, within) = labelled(&record.request, health.is_some()).unwrap_or_default();
        let ports = published_tcp(&self.lock(), &record.id);
        let by = match (probe, health) {
            (Some(ReadyProbe::Exec(argv)), _) => By::Exec(argv),
            (Some(ReadyProbe::Log(text)), _) => By::Log { text, from, since },
            (Some(ReadyProbe::Http { port, path }), _) => {
                match port.or_else(|| ports.first().copied()) {
                    Some(port) => By::Http { port, path },
                    None => By::Running,
                }
            }
            (Some(ReadyProbe::Health), Some(check)) => By::Health(check.clone()),
            _ if ports.is_empty() || !says_ports(agent) => By::Running,
            (Some(ReadyProbe::Port), _) => By::Ports(ports),
            _ => By::AnyPort(ports),
        };
        (by, within.unwrap_or(READY_WITHIN))
    }

    /// The run is recorded: its first probe is made now, unless it is ready already.
    pub(super) fn begin_ready(self: &Arc<Self>, id: &str, generation: u64) {
        let starting = {
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return;
            };
            runtime.ready.probing = runtime.ready.is_starting();
            runtime.ready.probing
        };
        if starting {
            self.probe_ready_in(id, generation, 0);
        } else {
            self.publish_in_kernel();
        }
    }

    /// On a Linux host each published port is the kernel's to translate once it takes connections
    /// ([`super::Runtime::accepts`], [`Engine::firewall`]); until then the engine's relay holds them.
    #[allow(clippy::print_stderr)] // WHY: the daemon's log is its standard error
    pub(super) fn publish_in_kernel(&self) {
        if !self.config.hosted {
            return;
        }
        let agent = self.lock().agent.clone();
        if let Some(agent) = agent
            && let Err(why) = self.firewall(&agent)
        {
            eprintln!(
                "publishing ports in the kernel: {} (the relay carries them)",
                why.message
            );
        }
    }

    fn probe_ready_in(self: &Arc<Self>, id: &str, generation: u64, after: Millis) {
        let (engine, id) = (Arc::clone(self), id.to_owned());
        self.timers.after(Duration::from_millis(after), move || {
            engine.probe_ready(&id, generation);
        });
    }

    /// One probe, and what follows from it: the next one, or the outcome told.
    fn probe_ready(self: &Arc<Self>, id: &str, generation: u64) {
        let (by, agent) = {
            let inner = self.lock();
            let run = inner
                .runtime
                .get(id)
                .filter(|r| r.generation == generation && r.ticket.is_some() && r.ready.probing);
            let (Some(run), Some(agent)) = (run, inner.agent.clone()) else {
                return;
            };
            (run.ready.by.clone(), agent)
        };
        #[cfg(test)]
        crate::testkit::wakes::woke(self, "ready");
        let found = self.look_ready(id, generation, &*agent, &by);
        if found.is_ok() && !by.is_of_ports() {
            // Which ports are open now: connections to them are then carried at once.
            self.look_listening(&*agent, &[id.to_owned()], true);
        }
        let action = {
            let mut inner = self.lock();
            let Some(runtime) = inner
                .runtime
                .get_mut(id)
                .filter(|r| r.generation == generation)
            else {
                return;
            };
            let run = &mut runtime.ready;
            let action = match &found {
                Ok(()) => run.machine.passed(clock()),
                Err(missing) => run.machine.missed(clock(), &plain(missing)),
            };
            run.probing = matches!(action, ReadyAction::Probe { .. });
            action
        };
        match action {
            ReadyAction::Probe { after } => self.probe_ready_in(id, generation, after),
            ReadyAction::Tell => self.ready_settled(id),
            ReadyAction::Nothing => {}
        }
    }

    /// A run became ready, or its bound went by: a late one's log says why, everyone listening and waiting is told,
    /// and its idle time starts now.
    pub(super) fn ready_settled(self: &Arc<Self>, id: &str) {
        let why = {
            let inner = self.lock();
            let run = inner.runtime.get(id).map(|r| &r.ready);
            run.and_then(Run::view).and_then(|v| v.why)
        };
        if let Some(why) = why {
            self.say_in_log(id, &format!("doze: {why}\n"));
            self.look_late_in(id);
        }
        // Late too: what does listen is no longer held back by a probe, and a UDP port by nothing.
        self.publish_in_kernel();
        {
            let mut inner = self.lock();
            self.emit(&mut inner, What::Container { id: id.to_owned() }, None);
            self.changed.notify_all();
        }
        let sleeps = |inner: &Inner<F>| inner.runtime.get(id).is_some_and(|r| r.service.is_some());
        if sleeps(&self.lock()) {
            self.touch_service(id);
        }
    }

    /// A run that is late and may still be setting itself up is looked at now and then, whether or not anybody connects;
    /// once it has had its time, its idle time begins.
    fn look_late_in(self: &Arc<Self>, id: &str) {
        let (generation, left) = {
            let inner = self.lock();
            let run = inner.runtime.get(id);
            run.map_or((0, 0), |r| (r.generation, r.ready.setting_up()))
        };
        if left == 0 {
            return;
        }
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let wait = left.min(self.config.late_look_ms);
        self.timers.after(Duration::from_millis(wait), move || {
            let left = {
                let inner = engine.lock();
                let run = inner.runtime.get(&id);
                let run = run.filter(|r| r.generation == generation && r.ready.is_late());
                run.map(|r| r.ready.setting_up())
            };
            match left {
                Some(0) => engine.touch_service(&id),
                Some(_) => {
                    engine.look_again(&id);
                    engine.look_late_in(&id);
                }
                None => {}
            }
        });
    }

    /// Somebody uses a container that was not ready in time: one more look at it, unless one is under way.
    pub(super) fn look_again(self: &Arc<Self>, id: &str) {
        let generation = {
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return;
            };
            if !runtime.ready.is_late() || std::mem::replace(&mut runtime.ready.probing, true) {
                return;
            }
            runtime.generation
        };
        self.probe_ready_in(id, generation, 0);
    }

    /// What one probe finds: `Err` says what is missing.
    fn look_ready(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        agent: &dyn Agent,
        by: &By,
    ) -> Result<(), String> {
        match by {
            By::Running => Ok(()),
            By::AnyPort(_) | By::Ports(_) => {
                self.look_listening(agent, &[id.to_owned()], true);
                let inner = self.lock();
                let heard = inner.runtime.get(id).and_then(|r| r.listening.as_ref());
                let nothing = Heard::default();
                by.settled_by(heard.map_or(&nothing, |(h, _)| h))
            }
            By::Health(check) => self.look_command(id, generation, &check.argv, check.timeout),
            By::Exec(argv) => self.look_command(id, generation, argv, RUN_MOST),
            By::Http { port, path } => look_http(agent, id, *port, path),
            By::Log { text, from, since } => self.look_log(id, generation, text, *from, *since),
        }
    }

    fn look_command(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        argv: &[String],
        patience: Duration,
    ) -> Result<(), String> {
        let command = argv.join(" ");
        match self.probed(id, generation, argv, patience.min(RUN_MOST)) {
            Ok((Some(0), _)) => Ok(()),
            Ok((Some(code), output)) => {
                let text = String::from_utf8_lossy(&output);
                let last = text.lines().rev().find(|l| !l.trim().is_empty());
                let last = plain(last.unwrap_or_default());
                let said: String = last.trim().chars().take(SAID_MOST).collect();
                Err(if said.is_empty() {
                    format!("`{command}` exited {code}")
                } else {
                    format!("`{command}` exited {code} ({said})")
                })
            }
            Ok((None, _)) => Err(format!("`{command}` did not end in time")),
            Err(why) => Err(format!("`{command}`: {}", why.message)),
        }
    }

    /// Reads what the log gained since the last look; where it got to is kept for the next. The engine's own lines are
    /// passed over: the one that says a run is late quotes the text that was looked for.
    fn look_log(
        &self,
        id: &str,
        generation: u64,
        text: &str,
        from: Position,
        since: u64,
    ) -> Result<(), String> {
        let log = self.logs.of(id).map_err(|e| e.to_string())?;
        let (mut at, mut buffer) = (from, Vec::new());
        loop {
            log.read(&mut at, &mut buffer, 1 << 20)
                .map_err(|e| e.to_string())?;
            if buffer.is_empty() {
                break;
            }
            let has = |r: crate::logs::Record<'_>| {
                !r.own && r.at_nanos >= since && String::from_utf8_lossy(r.data).contains(text)
            };
            if records(&buffer).any(has) {
                return Ok(());
            }
        }
        let mut inner = self.lock();
        let run = inner
            .runtime
            .get_mut(id)
            .filter(|r| r.generation == generation);
        if let Some(By::Log { from, .. }) = run.map(|r| &mut r.ready.by) {
            *from = at;
        }
        Err(format!("the log does not have {text:?}"))
    }

    /// A line of the engine's own in a container's log.
    pub(super) fn say_in_log(&self, id: &str, line: &str) {
        if let Ok(log) = self.logs.of(id) {
            let at = u64::try_from(crate::util::now_nanos()).unwrap_or(u64::MAX);
            log.say(line, at);
        }
    }

    /// How long a connection to `port` may wait for it to listen, in milliseconds: what is left of the run's bound
    /// while the port is not known to be open. 0: it is dialled once. While a probe the container names has not
    /// passed, this waits for it first, or until `left` (whoever makes it true wakes the waiters).
    pub(crate) fn hold_for(&self, id: &str, port: u16, left: &dyn Fn() -> bool) -> Millis {
        let named = |inner: &Inner<F>| {
            let run = inner.runtime.get(id).map(|r| &r.ready);
            run.is_some_and(Run::waits_for_probe) && !left()
        };
        let mut inner = self.lock();
        if named(&inner) {
            // The machine settles the run at its bound at the latest, or a probe's own time after it.
            inner = self
                .changed
                .wait_while(inner, |i| named(i))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        inner.runtime.get(id).map_or(0, |r| r.port_left(port))
    }

    /// Whether a connection to `port` would wait now: for the probe the container names, or for the port.
    pub(super) fn keeps_waiting(&self, id: &str, port: u16) -> bool {
        let inner = self.lock();
        let runtime = inner.runtime.get(id);
        runtime.is_some_and(|r| r.ready.waits_for_probe() || r.port_left(port) > 0)
    }

    /// What is left of the bound of a run that is still starting, in milliseconds; 0 of any other.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // WHY: only the names' front door asks, and Linux has none
    pub(super) fn starting_left(&self, id: &str) -> Millis {
        let inner = self.lock();
        let run = inner.runtime.get(id).map(|r| &r.ready);
        run.map_or(0, |r| r.machine.left(clock()))
    }

    /// What is left of the bound of whatever runs, for a use that cannot be told whether its port is open (UDP).
    pub(super) fn bound_left(&self, id: &str) -> Millis {
        let inner = self.lock();
        inner.runtime.get(id).map_or(0, |r| r.ready.bound_left())
    }

    /// A container's readiness as its view says it; `None` while it does not run.
    pub(super) fn ready_view(inner: &Inner<F>, id: &str) -> Option<ReadyView> {
        inner.runtime.get(id).and_then(|r| r.ready.view())
    }

    /// `container.ready`: waits until a running container is ready or its bound has gone by, and answers it and its
    /// readiness as they are then; at once when that is settled. `over` ends the wait early (whoever sets it wakes the waiters).
    ///
    /// # Errors
    /// `not-found`; `conflict` if it does not run, or its run ended while it was waited for; `cancelled`.
    pub(crate) fn wait_ready(
        &self,
        name: &str,
        over: &dyn Fn() -> bool,
    ) -> Result<(ContainerRecord, ReadyView), Fault> {
        let id = self.resolve(name)?;
        let conflict = |why: &str| fault(ErrorCode::Conflict, format!("Container {id} {why}"));
        let mut inner = self.lock();
        let mut waited: Option<u64> = None;
        loop {
            if over() {
                return Err(fault(ErrorCode::Cancelled, "the wait was cancelled"));
            }
            let Some(record) = inner.store.containers.get(&id) else {
                return Err(conflict("was removed"));
            };
            let runtime = inner.runtime.get(&id);
            let run = runtime.filter(|r| r.ticket.is_some() && !r.ready.is_off());
            let up = matches!(record.phase, Phase::Running | Phase::Paused) && !record.asleep;
            match run.filter(|_| up) {
                Some(run) if waited.is_some_and(|g| g != run.generation) => {
                    return Err(conflict("ended while it was starting"));
                }
                // The outcome as it is under this lock: the run may be over by the time anything else is asked.
                Some(run) => match run.ready.view() {
                    Some(view) if view.state != ReadyState::Starting => {
                        return Ok((record.clone(), view));
                    }
                    _ => waited = Some(run.generation),
                },
                None if waited.is_some() => return Err(conflict("ended while it was starting")),
                None if runtime.is_some_and(|r| r.waking.is_some()) => {}
                None => return Err(conflict("is not running")),
            }
            inner = self
                .changed
                .wait(inner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}
