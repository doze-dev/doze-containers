//! When a running container is ready, and its probing on the way there. The machine that says when a probe is due is
//! `doze-containers-policy`'s [`Readiness`]; this file feeds it.
//!
//! - What is probed ([`By`]) comes from the container's labels (`dev.doze.ready`, `dev.doze.ready-within`). One that
//!   names no probe is ready once every TCP port it publishes listens inside it; a doze stack's whose image or
//!   request has a health check, once that check's command passes.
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

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use doze_containers_policy::{Millis, Pace, READY_WITHIN, Readiness, ReadyAction, ReadyPhase};
use doze_containers_proto::control::{ReadyProbe, ReadyState, ReadyView, parse_ready_within};
use doze_containers_proto::guest::{LISTENERS_FEATURE, LISTENING_FEATURE, LISTENING_MOST, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket, labels};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, HealthConfig, Protocol};

use super::listening::Heard;
use super::{Engine, Inner, fault};
use crate::agent::Agent;
use crate::logs::{Position, records};
use crate::state::{ContainerRecord, Phase, What};
use crate::util::now_ms;

/// The most one command may take to answer. One that takes longer counts as a miss (nothing can stop it but the
/// container's end), and the next is made beside it.
const RUN_MOST: Duration = Duration::from_secs(10);
/// The most a server may take to answer the probe's request.
const ANSWER_MOST: Duration = Duration::from_secs(5);
/// How much of a command's last line is said.
const SAID_MOST: usize = 160;
/// The readiness clock begins here, so that a run taken over from a daemon before this one can have begun before
/// this daemon did.
const CLOCK_FROM: Millis = 1 << 40;

/// The readiness clock: monotonic, and still while the Mac sleeps (a lid closed on a starting database does not use
/// up its bound).
fn clock() -> Millis {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let mono = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis();
    CLOCK_FROM.saturating_add(Millis::try_from(mono).unwrap_or(CLOCK_FROM))
}

/// What a run is probed by.
#[derive(Debug, Clone, Default)]
pub(crate) enum By {
    /// Nothing: a process that runs is ready (it publishes no TCP port, or the agent cannot say what listens).
    #[default]
    Running,
    /// Each of these ports listens, on an address its published port reaches.
    Ports(Vec<u16>),
    /// The health check's command exits 0.
    Health(HealthConfig),
    /// A command exits 0.
    Exec(Vec<String>),
    /// `GET path` on the port answers 2xx or 3xx.
    Http { port: u16, path: String },
    /// A line of this run's output has the text. `from` is what has been read of the log; `since` leaves out an
    /// earlier run's lines (nanoseconds since the epoch) when where this run's begin is not known.
    Log {
        text: String,
        from: Position,
        since: u64,
    },
}

impl By {
    fn words(&self) -> String {
        match self {
            Self::Running => "running".to_owned(),
            Self::Ports(ports) => ports_said(ports),
            Self::Health(_) => ReadyProbe::Health.words(),
            Self::Exec(argv) => ReadyProbe::Exec(argv.clone()).words(),
            Self::Http { port, path } => format!("http :{port}{path}"),
            Self::Log { text, .. } => ReadyProbe::Log(text.clone()).words(),
        }
    }

    fn pace(&self) -> Pace {
        match self {
            Self::Running | Self::Ports(_) | Self::Log { .. } => Pace::LOOK,
            Self::Health(_) | Self::Exec(_) | Self::Http { .. } => Pace::RUN,
        }
    }
}

/// `port 80`, `ports 80, 443`.
fn ports_said(ports: &[u16]) -> String {
    let list: Vec<String> = ports.iter().map(u16::to_string).collect();
    let noun = if ports.len() == 1 { "port" } else { "ports" };
    format!("{noun} {}", list.join(", "))
}

/// Whether `port` is past the end of a list the agent cut at its most (it says the lowest): nothing is known of it.
fn beyond(port: u16, heard: &Heard) -> bool {
    heard.open.len() >= LISTENING_MOST && heard.open.last().is_some_and(|last| port > *last)
}

/// What of `ports` is not there in what the container was heard to listen on; `None`: nothing.
fn missing(ports: &[u16], heard: &Heard) -> Option<String> {
    let absent: Vec<u16> = ports
        .iter()
        .copied()
        .filter(|p| !heard.open.contains(p) && !beyond(*p, heard))
        .collect();
    let on_loopback = |p: &u16| heard.loopback.as_ref().is_some_and(|l| l.contains(p));
    if absent.is_empty() {
        return None;
    }
    let does = if absent.len() == 1 { "does" } else { "do" };
    if absent.iter().all(on_loopback) {
        let listens = if absent.len() == 1 {
            "listens"
        } else {
            "listen"
        };
        return Some(format!(
            "{} {listens} on the container's loopback only (have the program listen on 0.0.0.0)",
            ports_said(&absent)
        ));
    }
    Some(format!("{} {does} not listen", ports_said(&absent)))
}

/// One run's readiness, kept in its `Runtime`.
#[derive(Debug, Default)]
pub(crate) struct Run {
    machine: Readiness,
    by: By,
    /// A probe is due or under way: another is not begun beside it.
    probing: bool,
    /// This daemon started the run, so how long it took is known.
    watched: bool,
}

impl Run {
    /// A run that began `ago` before now. One with nothing to probe is ready as it begins.
    fn begun(by: By, within: Millis, ago: Millis, watched: bool) -> Self {
        let mut machine = Readiness::default();
        let now = clock();
        let _ = machine.began(now.saturating_sub(ago), within, by.pace());
        if matches!(by, By::Running) {
            let _ = machine.passed(now);
        }
        Self {
            machine,
            by,
            probing: false,
            watched,
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.machine.phase(), ReadyPhase::Ready { .. })
    }

    pub(crate) fn is_starting(&self) -> bool {
        *self.machine.phase() == ReadyPhase::Starting
    }

    fn is_off(&self) -> bool {
        *self.machine.phase() == ReadyPhase::Off
    }

    /// The run is over.
    pub(crate) fn ended(&mut self) {
        let _ = self.machine.ended();
        self.probing = false;
    }

    /// What is left of the time the run was given, in milliseconds, whether or not its probe has passed; 0 once it
    /// is over.
    fn bound_left(&self) -> Millis {
        if self.is_off() {
            return 0;
        }
        self.machine.deadline().saturating_sub(clock())
    }

    /// The container was heard to listen: whether that settles a port probe.
    pub(super) fn heard(&mut self, heard: &Heard) -> bool {
        let settled = matches!(&self.by, By::Ports(ports) if missing(ports, heard).is_none())
            && self.machine.passed(clock()) == ReadyAction::Tell;
        // Whichever look found it, the probe that was due next is not made.
        self.probing &= !settled;
        settled
    }

    fn view(&self) -> Option<ReadyView> {
        let within_ms = self.machine.within();
        let (state, took_ms, why) = match self.machine.phase() {
            ReadyPhase::Off => return None,
            ReadyPhase::Starting => (ReadyState::Starting, None, None),
            ReadyPhase::Ready { took } => (ReadyState::Ready, self.watched.then_some(*took), None),
            ReadyPhase::NotReady { missing } => {
                (ReadyState::NotReady, None, Some(late(within_ms, missing)))
            }
        };
        Some(ReadyView {
            state,
            probe: self.by.words(),
            within_ms,
            took_ms,
            why,
        })
    }
}

/// Why a run is not ready, in a sentence.
fn late(within_ms: Millis, missing: &str) -> String {
    let within = if within_ms.is_multiple_of(1000) {
        format!("{} s", within_ms / 1000)
    } else {
        format!("{within_ms} ms")
    };
    format!("not ready within {within}: {missing}")
}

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
    /// Whether a connection to the published port `p` would be taken now: the run is ready, and the port listens as far
    /// as is known (an agent that cannot say, and UDP, which nothing says it of, are not held against it).
    pub(super) fn accepts(&self, p: &doze_runspec::net::Published) -> bool {
        let listens = p.protocol != Protocol::Tcp
            || self.listening.as_ref().is_none_or(|(heard, _)| {
                heard.open.contains(&p.container_port) || beyond(p.container_port, heard)
            });
        self.ready.is_ready() && listens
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
        Run::begun(by, within, 0, true)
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
        Run::begun(by, within, ago.min(CLOCK_FROM), false)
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
            (None, Some(check)) if super::stacks_own(&record.request.labels) => {
                By::Health(check.clone())
            }
            _ if ports.is_empty() || !says_ports(agent) => By::Running,
            _ => By::Ports(ports),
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

    /// On a Linux host a container's published ports are the kernel's to translate only once it is ready and
    /// they listen ([`Engine::firewall`]); until then the engine's relay holds its connections.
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
        if found.is_ok() && !matches!(by, By::Ports(_)) {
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
                Err(missing) => run.machine.missed(clock(), missing),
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
        match why {
            Some(why) => self.say_in_log(id, &format!("doze: {why}\n")),
            None => self.publish_in_kernel(),
        }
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

    /// Somebody uses a container that was not ready in time: one more look at it, unless one is under way.
    pub(super) fn look_again(self: &Arc<Self>, id: &str) {
        let generation = {
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(id) else {
                return;
            };
            let late = matches!(runtime.ready.machine.phase(), ReadyPhase::NotReady { .. });
            if !late || std::mem::replace(&mut runtime.ready.probing, true) {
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
            By::Ports(ports) => {
                self.look_listening(agent, &[id.to_owned()], true);
                let inner = self.lock();
                let heard = inner.runtime.get(id).and_then(|r| r.listening.as_ref());
                let nothing = Heard::default();
                missing(ports, heard.map_or(&nothing, |(h, _)| h)).map_or(Ok(()), Err)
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
        match self.capture_in_run(id, generation, argv.to_vec(), patience.min(RUN_MOST)) {
            Ok((Some(0), _)) => Ok(()),
            Ok((Some(code), output)) => {
                let text = String::from_utf8_lossy(&output);
                let last = text.lines().rev().find(|l| !l.trim().is_empty());
                let said: String = last
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .take(SAID_MOST)
                    .collect();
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

    /// Reads what the log gained since the last look; where it got to is kept for the next.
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
                r.at_nanos >= since && String::from_utf8_lossy(r.data).contains(text)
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

    /// A line of the engine's own in a container's log (standard error).
    pub(super) fn say_in_log(&self, id: &str, line: &str) {
        if let Ok(log) = self.logs.of(id) {
            let at = u64::try_from(crate::util::now_nanos()).unwrap_or(u64::MAX);
            let _ = log.write(2, line.as_bytes(), at);
        }
    }

    /// How long a connection to `port` may wait for it to listen, in milliseconds: what is left of the run's bound
    /// while the port is not known to be open. 0: it is dialled once. While a probe the container names has not
    /// passed, this waits for it first.
    pub(crate) fn hold_for(&self, id: &str, port: u16) -> Millis {
        let named = |inner: &Inner<F>| {
            let run = inner.runtime.get(id).map(|r| &r.ready);
            run.is_some_and(|r| r.is_starting() && !matches!(r.by, By::Ports(_)))
        };
        let mut inner = self.lock();
        if named(&inner) {
            // The machine settles the run at its bound at the latest, or a probe's own time after it.
            inner = self
                .changed
                .wait_while(inner, |i| named(i))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        let Some(runtime) = inner.runtime.get(id) else {
            return 0;
        };
        let open = runtime
            .listening
            .as_ref()
            .is_some_and(|(heard, _)| heard.open.contains(&port));
        if open { 0 } else { runtime.ready.bound_left() }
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

    /// `container.ready`: waits until a running container is ready or its bound has gone by, and answers it as it is
    /// then; at once when that is settled. `over` ends the wait early (whoever sets it wakes the waiters).
    ///
    /// # Errors
    /// `not-found`; `conflict` if it does not run, or its run ended while it was waited for; `cancelled`.
    pub(crate) fn wait_ready(
        &self,
        name: &str,
        over: &dyn Fn() -> bool,
    ) -> Result<ContainerRecord, Fault> {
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
                Some(run) if !run.ready.is_starting() => return Ok(record.clone()),
                Some(run) => waited = Some(run.generation),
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

/// `GET path` on the container's port, from inside the VM.
fn look_http(agent: &dyn Agent, id: &str, port: u16, path: &str) -> Result<(), String> {
    let ticket = StreamTicket(format!(
        "d-{}-r{}",
        std::process::id(),
        super::ports::next_dial()
    ));
    let dial = Op::Dial {
        container: id.to_owned(),
        port,
        address: None,
        stdio: ticket.clone(),
        protocol: None,
        wait_ms: 0,
    };
    agent
        .call(dial)
        .map_err(|_| format!("port {port} does not accept connections"))?;
    let mut stream = agent.open_stream(&ticket).map_err(|f| f.message)?;
    let closer = stream.split().map_err(|e| e.to_string())?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: doze-ready\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    let (told, answer) = std::sync::mpsc::channel();
    let reader = std::thread::Builder::new()
        .name("ready-http".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut head = Vec::new();
            let mut chunk = [0u8; 64];
            if stream.write_all(request.as_bytes()).is_ok() {
                while head.len() < STATUS_BYTES {
                    match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => {
                            head.extend_from_slice(chunk.get(..n).unwrap_or_default())
                        }
                        _ => break,
                    }
                }
            }
            let _ = told.send(head);
        });
    let head = reader
        .map_err(|e| e.to_string())
        .and_then(|_| answer.recv_timeout(ANSWER_MOST).map_err(|_| String::new()));
    closer.close();
    match head {
        Ok(head) => match status_of(&head) {
            Some(status @ 200..=399) if status < 400 => Ok(()),
            Some(status) => Err(format!("GET {path} on port {port} answered {status}")),
            None => Err(format!("GET {path} on port {port} did not answer http")),
        },
        Err(_) => Err(format!("GET {path} on port {port} did not answer in time")),
    }
}

/// `HTTP/1.1 200`: what is read of an answer.
const STATUS_BYTES: usize = 12;

/// The status of an HTTP/1 answer that begins so.
fn status_of(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head.get(..STATUS_BYTES)?).ok()?;
    let (version, code) = line.split_once(' ')?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    code.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{Heard, late, missing, status_of};

    #[test]
    fn an_answers_status_is_read_from_its_first_bytes() {
        assert_eq!(status_of(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(status_of(b"HTTP/1.0 503"), Some(503));
        for bad in [
            &b"HTTP/1.1 20"[..],
            b"SSH-2.0-OpenSSH",
            b"HTTP/1.1 abc",
            b"",
            b"\x16\x03\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        ] {
            assert_eq!(status_of(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn what_is_missing_names_the_ports_and_the_loopback() {
        let heard = |open: &[u16], loopback: Option<&[u16]>| Heard {
            open: open.to_vec(),
            loopback: loopback.map(<[u16]>::to_vec),
        };
        assert_eq!(missing(&[80], &heard(&[80, 443], None)), None);
        assert_eq!(
            missing(&[80], &heard(&[], None)).unwrap(),
            "port 80 does not listen"
        );
        assert_eq!(
            missing(&[80, 443], &heard(&[], Some(&[80]))).unwrap(),
            "ports 80, 443 do not listen"
        );
        assert_eq!(
            missing(&[80, 443], &heard(&[443], Some(&[80]))).unwrap(),
            "port 80 listens on the container's loopback only (have the program listen on 0.0.0.0)"
        );
        assert_eq!(late(90_000, "x"), "not ready within 90 s: x");
        assert_eq!(late(1_500, "x"), "not ready within 1500 ms: x");
    }
}
