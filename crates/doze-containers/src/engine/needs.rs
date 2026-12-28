//! What needs the person: the conditions the engine itself knows of, each told as a `needs-you` event when it
//! begins or changes and taken back when it ends, and kept (bounded) for a client that connects later.
//!
//! | kind | subject | begins | ends |
//! |---|---|---|---|
//! | `container-keeps-exiting` | the container's id | 3 failed exits within 60 s ([`doze_containers_policy::Exits`]) | it exits with 0, is stopped by the user, goes 60 s without failing, or is removed |
//! | `record-damaged` | the container's id | the engine started and the container's record did not read, or is gone while its files are there | the engine starts with the file no longer there |
//! | `volume-elsewhere` | the volume's name | the engine started, and the volume's data is on its own disk although its options name a folder or a server | the volume is removed |
//! | `port-taken` | the container's id | a start could not bind a published port another program holds | a start binds its ports, or it is removed |
//! | `pull-failed` | the reference | a pull failed at the registry or on the disk | a pull of the same reference works |
//! | `wake-failed` | empty (the engine) | a wake of the VM failed | a wake works |
//! | `disk-full` | empty (the engine) | the agent says the containers' disk is full | it has room, or is only nearly full ([`disk`]) |
//! | `disk-nearly-full` | empty (the engine) | the disk is nearly full and could not grow (the agent grows it first when its device has room) | it has room again, or is full |
//! | `flush-failed` | empty (the engine) | the Mac's drive refused a full flush of the disk's image ([`flush`]) | another VM starts |
//! | `out-of-memory` | the container's id | the kernel killed its process for memory (`oom`), said with the limit it met and the fix ([`oom`]) | a later run ends another way, somebody starts it again, or it is removed |
//!
//! Nothing here tries anything again: a notice says what happened and waits for a person.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_policy::ExitsVerdict;
use doze_containers_proto::control::NeedsYouView;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::binds::said_elsewhere;
use super::{Engine, Inner, fault};
use crate::state::{ContainerRecord, DockerEvent, What};
use crate::util::now_ms;

pub mod disk;
pub mod flush;
pub mod holder;
pub mod oom;

pub use disk::{DISK_FULL, DISK_NEARLY_FULL};
pub use flush::FLUSH_FAILED;
pub use oom::OUT_OF_MEMORY;

/// A container exits with a failure again and again.
pub const KEEPS_EXITING: &str = "container-keeps-exiting";
/// A published port could not be bound: another program holds it.
pub const PORT_TAKEN: &str = "port-taken";
/// A container's record did not read, or is gone.
pub const RECORD_DAMAGED: &str = "record-damaged";
/// A volume's data is not where its options say.
pub const VOLUME_ELSEWHERE: &str = "volume-elsewhere";
/// A pull failed.
pub const PULL_FAILED: &str = "pull-failed";
/// The VM could not be woken.
pub const WAKE_FAILED: &str = "wake-failed";
/// The notices kept at once; past it the oldest is taken back.
const MOST: usize = 64;

/// Who holds a port a container wanted.
enum Who {
    /// Another container of this engine, by name.
    Container(String),
    /// A process the system names.
    Process(holder::Holder),
    /// The system does not say.
    Unknown,
}

/// One thing that needs the person, while it lasts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    /// Which condition: one of the kinds above. Stable: clients branch on it.
    pub kind: &'static str,
    /// What it is about (see the table).
    pub subject: String,
    /// The sentence for a person, and what they can do.
    pub fault: Fault,
    /// The facts the sentence was made from, by name (`port`, `holder_pid`, `exit_code`, `step`, ...).
    pub details: BTreeMap<String, String>,
    /// When it began: milliseconds since the Unix epoch.
    pub since_ms: u64,
}

impl Need {
    /// The notice as the control protocol carries it while it stands (`EngineView::needs_you`).
    #[must_use]
    pub fn view(&self) -> NeedsYouView {
        NeedsYouView {
            fault: self.fault.clone(),
            kind: self.kind.to_owned(),
            subject: self.subject.clone(),
            cleared: false,
            since_ms: self.since_ms,
            details: self.details.clone(),
        }
    }
}

fn told(need: &Need, over: bool) -> (What, DockerEvent) {
    let what = What::NeedsYou {
        kind: need.kind.to_owned(),
        subject: need.subject.clone(),
        fault: (!over).then(|| need.fault.clone()),
        was: over.then(|| need.fault.clone()),
        details: need.details.clone(),
        since_ms: need.since_ms,
    };
    let mut attributes = need.details.clone();
    attributes.insert("kind".to_owned(), need.kind.to_owned());
    attributes.insert("subject".to_owned(), need.subject.clone());
    attributes.insert("message".to_owned(), need.fault.message.clone());
    let state = if over { "cleared" } else { "raised" };
    attributes.insert("state".to_owned(), state.to_owned());
    let docker = DockerEvent {
        kind: "daemon".into(),
        action: "needs-you".into(),
        id: "doze-containers".into(),
        attributes,
    };
    (what, docker)
}

fn details<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, String> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

impl<F: Fs> Engine<F> {
    /// What needs the person right now, oldest first. From memory: nothing is asked of the VM.
    #[must_use]
    pub fn needs(&self) -> Vec<Need> {
        self.lock().needs.clone()
    }

    /// A condition began, or what there is to say about it changed. Said once: the same notice again is not
    /// an event.
    pub(crate) fn need(
        &self,
        inner: &mut Inner<F>,
        (kind, subject): (&'static str, &str),
        fault: Fault,
        details: BTreeMap<String, String>,
    ) {
        let same = |n: &Need| n.kind == kind && n.subject == subject;
        let since_ms = match inner.needs.iter().position(same) {
            Some(at) => {
                let known = inner.needs.remove(at);
                if known.fault == fault && known.details == details {
                    inner.needs.insert(at, known);
                    return;
                }
                known.since_ms
            }
            None => now_ms(),
        };
        let need = Need {
            kind,
            subject: subject.to_owned(),
            fault,
            details,
            since_ms,
        };
        let (what, docker) = told(&need, false);
        inner.needs.push(need);
        self.emit(inner, what, Some(docker));
        while inner.needs.len() > MOST {
            let oldest = inner.needs.remove(0);
            let (what, docker) = told(&oldest, true);
            self.emit(inner, what, Some(docker));
        }
    }

    /// At the start: says which containers are not here because their records did not read.
    pub(crate) fn say_damaged(&self) {
        let mut inner = self.lock();
        for aside in inner.store.aside.clone() {
            let message = format!(
                "the container {} is not started: its record is damaged or gone (what is left of it is in {}). Its files and its volumes are kept: make the container again with the same volumes to go on with their \
                 data. When you need nothing more of its own files, docker rm {} frees them, and leaves the volumes",
                aside.id,
                aside.path.display(),
                aside.id.get(..12).unwrap_or(&aside.id)
            );
            eprintln!("state: {message}");
            let why = fault(ErrorCode::Host, message);
            self.need(
                &mut inner,
                (RECORD_DAMAGED, &aside.id),
                why,
                BTreeMap::new(),
            );
        }
    }

    /// At the start: says which volumes an engine before this one made on its own disk, against their options. To use the
    /// folder now would hide what is there.
    pub(crate) fn say_elsewhere(&self) {
        let mut inner = self.lock();
        let volumes: Vec<(String, String)> = inner
            .store
            .volumes
            .values()
            .filter_map(|v| Some((v.name.clone(), said_elsewhere(v)?.to_owned())))
            .collect();
        for (name, device) in volumes {
            let mut why = fault(
                ErrorCode::Host,
                format!(
                    "the data of the volume {name} is on the engine's own disk, and not in {device}, which its options name: an \
                     older engine took the options and did not use them"
                ),
            );
            why.hint = Some(format!(
                "it stays in use there. Do not remove the volume (docker compose down -v does) before you have copied what it \
                 holds, for instance with docker cp. Then remove it and make it again to have it in {device}"
            ));
            eprintln!("volumes: {}", why.message);
            let details = details([("device", device)]);
            self.need(&mut inner, (VOLUME_ELSEWHERE, &name), why, details);
        }
    }

    /// A condition ended: its notice, if there was one, is taken back.
    pub(crate) fn need_over(&self, inner: &mut Inner<F>, kind: &str, subject: &str) {
        let same = |n: &Need| n.kind == kind && n.subject == subject;
        if let Some(at) = inner.needs.iter().position(same) {
            let (what, docker) = told(&inner.needs.remove(at), true);
            self.emit(inner, what, Some(docker));
        }
    }

    /// A container is gone: so is everything that was said about it.
    pub(crate) fn needs_gone(&self, inner: &mut Inner<F>, id: &str) {
        for kind in [KEEPS_EXITING, PORT_TAKEN, OUT_OF_MEMORY] {
            self.need_over(inner, kind, id);
        }
        if let Some(runtime) = inner.runtime.get_mut(id) {
            runtime.failures = doze_containers_policy::Exits::new();
        }
    }

    /// A container's process ended: the rule is asked whether it keeps exiting. `asked` is an exit somebody
    /// asked for (the user's stop, the engine's sleep, a VM that went away).
    pub(crate) fn exit_noted(
        self: &Arc<Self>,
        inner: &mut Inner<F>,
        record: &ContainerRecord,
        code: i32,
        asked: bool,
    ) {
        let (id, now) = (record.id.as_str(), now_ms());
        let failures = &mut inner.runtime.entry(id.to_owned()).or_default().failures;
        let verdict = failures.exited(code, asked, now);
        let deadline = failures.deadline();
        match verdict {
            ExitsVerdict::Quiet => {}
            ExitsVerdict::Recovered => self.need_over(inner, KEEPS_EXITING, id),
            ExitsVerdict::KeepsExiting { times, within } => {
                let secs = within.div_ceil(1000);
                let mut why = fault(
                    ErrorCode::Conflict,
                    format!(
                        "{} keeps exiting: exit code {code}, {times} times in {secs} s",
                        record.name
                    ),
                );
                why.hint = Some("read its log, then fix what it needs or stop it".into());
                let facts = details([
                    ("container", record.name.clone()),
                    ("exit_code", code.to_string()),
                    ("times", times.to_string()),
                    ("within_ms", within.to_string()),
                ]);
                self.need(inner, (KEEPS_EXITING, id), why, facts);
            }
        }
        if let Some(at) = deadline {
            let (engine, id) = (Arc::clone(self), id.to_owned());
            let wait = Duration::from_millis(at.saturating_sub(now) + 1);
            self.timers.after(wait, move || engine.exits_tick(&id));
        }
    }

    /// A window after a failed exit: if nothing failed since, the notice is over.
    pub(crate) fn exits_tick(&self, id: &str) {
        let mut inner = self.lock();
        let verdict = inner.runtime.get_mut(id).map(|r| r.failures.tick(now_ms()));
        if verdict == Some(ExitsVerdict::Recovered) {
            self.need_over(&mut inner, KEEPS_EXITING, id);
        }
    }

    /// A start could not bind `address`: somebody holds it. Who, as far as can be told: a sleeping container of
    /// this engine (its listener stays while it sleeps), or the process the system names
    /// ([`holder::holder_of`]).
    pub(crate) fn port_taken(&self, id: &str, name: &str, address: SocketAddr, udp: bool) {
        let port = address.port();
        let ours = {
            let inner = self.lock();
            let other = inner
                .listeners
                .iter()
                .find(|(other, bound)| *other != id && bound.iter().any(|b| b.holds(port, udp)));
            other.and_then(|(other, _)| inner.store.containers.get(other).map(|c| c.name.clone()))
        };
        // Asked of the system outside the engine's lock: it runs a program.
        let holder = if ours.is_none() {
            holder::holder_of(port, udp)
        } else {
            None
        };
        let who = match (ours, holder) {
            (Some(container), _) => Who::Container(container),
            (None, Some(holder)) => Who::Process(holder),
            (None, None) => Who::Unknown,
        };
        let mut inner = self.lock();
        self.port_need(&mut inner, (id, name), (port, udp), who);
    }

    /// A start was refused a port that another container of this engine publishes (the engine's own book says
    /// so, before any bind): that container is named.
    pub(crate) fn port_allocated(
        &self,
        inner: &mut Inner<F>,
        record: &ContainerRecord,
        ports: &[doze_runspec::PortMapping],
    ) {
        let held = ports.iter().find_map(|mapping| {
            let doze_runspec::HostPort::Fixed(port) = mapping.host_port else {
                return None;
            };
            let published = &inner.store.net.state.published;
            let other = published.iter().find(|p| {
                p.host_port == port && p.protocol == mapping.protocol && p.container != record.id
            })?;
            let udp = mapping.protocol == doze_runspec::Protocol::Udp;
            Some((port, udp, other.container.clone()))
        });
        let Some((port, udp, other)) = held else {
            return;
        };
        let other = inner
            .store
            .containers
            .get(&other)
            .map_or(other, |c| c.name.clone());
        self.port_need(
            inner,
            (&record.id, &record.name),
            (port, udp),
            Who::Container(other),
        );
    }

    fn port_need(
        &self,
        inner: &mut Inner<F>,
        (id, name): (&str, &str),
        (port, udp): (u16, bool),
        who: Who,
    ) {
        let protocol = if udp { "udp" } else { "tcp" };
        let mut facts = details([
            ("container", name.to_owned()),
            ("port", port.to_string()),
            ("protocol", protocol.to_owned()),
        ]);
        let who = match who {
            Who::Container(container) => {
                facts.insert("holder_container".into(), container.clone());
                format!("the container {container}")
            }
            Who::Process(holder) => {
                facts.insert("holder_pid".into(), holder.pid.to_string());
                facts.insert("holder_name".into(), holder.name.clone());
                format!("pid {} ({})", holder.pid, holder.name)
            }
            Who::Unknown => "another program".to_owned(),
        };
        let shown = if udp {
            format!("{port}/udp")
        } else {
            port.to_string()
        };
        let mut why = fault(
            ErrorCode::Host,
            format!("{name} did not start: port {shown} is taken by {who}"),
        );
        why.hint = Some("stop what holds the port, or publish another one".into());
        self.need(inner, (PORT_TAKEN, id), why, facts);
    }

    /// A pull failed at the registry or on the disk (a reference that is not one is the caller's slip, and is
    /// told to the caller alone). A registry's refusal is said in its own words (it wants a login, the login is
    /// wrong or has no access, it is limiting requests and when it said to come back), with what to do as the
    /// hint and which it was as the `refusal` detail. The login itself is never part of a notice.
    pub(crate) fn pull_failed(
        &self,
        reference: &str,
        why: &Fault,
        refusal: Option<&crate::remote::Refusal>,
    ) {
        if !matches!(why.code, ErrorCode::Registry | ErrorCode::Host) {
            return;
        }
        let mut facts = details([
            ("image", reference.to_owned()),
            ("reason", why.message.clone()),
        ]);
        let mut told = fault(
            why.code,
            format!("Pulling {reference} failed: {}", why.message),
        );
        told.hint.clone_from(&why.hint);
        if let Some(refusal) = refusal {
            facts.insert("refusal".into(), refusal.word().into());
            if matches!(refusal, crate::remote::Refusal::WantsLogin) {
                facts.insert("wants_login".into(), "true".into());
            }
            if let crate::remote::Refusal::Limited(Some(secs)) = refusal {
                facts.insert("retry_after_secs".into(), secs.to_string());
            }
        }
        let mut inner = self.lock();
        self.need(&mut inner, (PULL_FAILED, reference), told, facts);
    }

    /// A pull worked: what was said of an earlier one of the same reference is over.
    pub(crate) fn pull_worked(&self, reference: &str) {
        let mut inner = self.lock();
        self.need_over(&mut inner, PULL_FAILED, reference);
    }

    /// A wake of the VM failed at `step` (`boot`, `agent`, `mounts`).
    pub(crate) fn wake_failed(&self, inner: &mut Inner<F>, step: Option<String>, why: &Fault) {
        let step = step.unwrap_or_else(|| "boot".to_owned());
        let mut told = fault(
            ErrorCode::WakeFailed,
            format!(
                "The containers engine could not wake, at {step}: {}",
                why.message
            ),
        );
        told.hint.clone_from(&why.hint);
        let facts = details([("step", step), ("problem", why.message.clone())]);
        self.need(inner, (WAKE_FAILED, ""), told, facts);
    }
}
