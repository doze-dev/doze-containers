//! Containers on a network of their own making (`docker network create`, a Compose project's) reach each other by
//! name. A sleeper is on no network: its process has ended, so nobody can resolve it, and nothing a neighbour does
//! can wake it. So the containers that share such a network, directly or through others, sleep and wake together:
//!
//! - none of them is put to sleep while another is in use, is still within its own idle time, or never sleeps;
//! - a use of any of them is a use of all of them: the sleepers are started first (and waited for until they listen
//!   again), the frozen thawed, and every idle clock starts again;
//! - while such a wake is under way none of them freezes or sleeps ([`Kept`]), however short its own idle time: what was
//!   woken first is still up when what needs it runs.
//!
//! The default bridge has no names and is not such a network. A doze stack's containers (its daemon says when they
//! sleep) and the builder are left out.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_policy::{SECOND, ServiceState};
use doze_containers_proto::control::Sleep;
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, NetworkMode, Protocol};

use super::{Engine, Inner, Trigger};
use crate::state::{ContainerRecord, Phase};
use crate::util::now_ms;

/// How soon a container held awake by a neighbour is looked at again, at the latest.
const LOOK_AGAIN: u64 = 5 * SECOND;
/// How soon, at the earliest.
const LOOK_SOONEST: u64 = 200;
/// How long a use waits for a woken neighbour to listen where it listened before.
const NEIGHBOUR_PATIENCE: Duration = Duration::from_secs(10);

/// How long a port that may have been the kernel's choice is waited for once the others listen.
const PERHAPS_PATIENCE: Duration = Duration::from_secs(1);
/// The ports Linux gives a program that asks for any (`net.ipv4.ip_local_port_range`, as it is unless changed).
const ANY_PORT: std::ops::RangeInclusive<u16> = 32_768..=60_999;

/// The ports a woken neighbour is waited for on: those it was heard to listen on before it slept.
#[derive(Debug, PartialEq, Eq)]
struct Awaited {
    /// Those that come back.
    sure: Vec<u16>,
    /// Those that may have been the kernel's choice (a program listening on port 0: a worker's, a debugger's), and are
    /// then another number in each run. Nobody can have been told such a port, but a fixed one can look the same
    /// (gRPC's 50051): they get a moment after the others.
    perhaps: Vec<u16>,
}

impl Awaited {
    fn of(heard: &[u16], declared: &[u16]) -> Self {
        let any = |p: &u16| ANY_PORT.contains(p) && !declared.contains(p);
        let (perhaps, sure): (Vec<u16>, Vec<u16>) = heard.iter().copied().partition(any);
        if sure.is_empty() {
            // With nothing else to go by they are waited for as any other.
            return Self {
                sure: perhaps,
                perhaps: sure,
            };
        }
        Self { sure, perhaps }
    }
}

/// The networks of `request` on which containers find each other by name.
fn named_networks(request: &ContainerRequest) -> impl Iterator<Item = &str> {
    let first = match &request.network_mode {
        NetworkMode::Named(name) => Some(name.as_str()),
        _ => None,
    };
    first
        .into_iter()
        .chain(request.extra_networks.iter().map(String::as_str))
        .filter(|n| !matches!(*n, "bridge" | "host" | "none"))
}

fn grouped(record: &ContainerRecord) -> bool {
    !super::stacks_own(&record.request.labels)
        && !crate::build::kit::is_managed(&record.request.labels)
}

/// Every other running container (asleep is running) joined to `id` by shared networks, oldest first: what was
/// made first is what the later ones were made to use.
fn group<F: Fs>(inner: &Inner<F>, id: &str) -> Vec<String> {
    let Some(start) = inner.store.containers.get(id).filter(|c| grouped(c)) else {
        return Vec::new();
    };
    let mut networks: BTreeSet<&str> = named_networks(&start.request).collect();
    if networks.is_empty() {
        return Vec::new();
    }
    let mut left: Vec<&ContainerRecord> = inner
        .store
        .containers
        .values()
        .filter(|c| c.id != id && c.phase == Phase::Running && grouped(c))
        .collect();
    let mut found: Vec<&ContainerRecord> = Vec::new();
    loop {
        let (joined, rest): (Vec<_>, Vec<_>) = left
            .into_iter()
            .partition(|c| named_networks(&c.request).any(|n| networks.contains(n)));
        if joined.is_empty() {
            break;
        }
        for c in &joined {
            networks.extend(named_networks(&c.request));
        }
        found.extend(joined);
        left = rest;
    }
    found.sort_by(|a, b| {
        a.created_ms
            .cmp(&b.created_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    found.into_iter().map(|c| c.id.clone()).collect()
}

/// The group of a use that wakes some of it, kept up until this is dropped: when the use has its container running.
#[must_use]
pub(super) struct Kept<F: Fs> {
    engine: Arc<Engine<F>>,
    ids: Vec<String>,
}

impl<F: Fs> Drop for Kept<F> {
    fn drop(&mut self) {
        let mut inner = self.engine.lock();
        for id in &self.ids {
            let Some(runtime) = inner.runtime.get_mut(id) else {
                continue;
            };
            runtime.wanted = runtime.wanted.saturating_sub(1);
            // Its idle time starts now. The timer that is set finds the later deadline when it fires.
            if let Some(service) = runtime.service.as_mut()
                && service.state() == ServiceState::Awake
            {
                let _ = service.activity(now_ms());
            }
        }
    }
}

/// Until when the group keeps `id` awake: `None` if it may sleep now.
pub(super) fn held_until<F: Fs>(inner: &Inner<F>, id: &str, now: u64) -> Option<u64> {
    if inner.runtime.get(id).is_some_and(|r| r.wanted > 0) {
        return Some(now + SECOND);
    }
    group(inner, id)
        .iter()
        .filter_map(|other| {
            let record = inner.store.containers.get(other)?;
            if record.asleep {
                return None;
            }
            let Sleep::After(secs) = record.sleep else {
                return Some(now + LOOK_AGAIN);
            };
            let Some(runtime) = inner.runtime.get(other) else {
                return Some(now + LOOK_AGAIN);
            };
            let starting = runtime.ready.may_set_up() || runtime.waking.is_some();
            if starting || super::sleep::user_of(inner, other).is_some() {
                return Some(now + SECOND);
            }
            let Some(service) = runtime.service.as_ref() else {
                return Some(now + LOOK_AGAIN);
            };
            match service.state() {
                ServiceState::Frozen | ServiceState::Asleep => None,
                ServiceState::Waking => Some(now + SECOND),
                ServiceState::Awake => service
                    .idle_since()
                    .map(|since| since + u64::from(secs) * SECOND)
                    .filter(|at| *at > now),
            }
        })
        .max()
        .map(|at| at.clamp(now + LOOK_SOONEST, now + LOOK_AGAIN))
}

impl<F: Fs> Engine<F> {
    /// Makes the rest of `id`'s group ready for a use of it. Called before `id`'s own lock is taken: each
    /// neighbour is woken under its own lock, one at a time. A neighbour that will not wake is said in the log and
    /// does not fail the use. What it answers is held until the use has its own container running.
    pub(super) fn rouse_group(self: &Arc<Self>, id: &str, by: Trigger) -> Kept<F> {
        let (asleep, frozen, awake, kept) = {
            let mut inner = self.lock();
            let mut asleep = Vec::new();
            let mut frozen = Vec::new();
            let mut awake = Vec::new();
            let others = group(&inner, id);
            let kept = Self::keep(self, &mut inner, id, &others);
            for other in others {
                let Some(record) = inner.store.containers.get(&other) else {
                    continue;
                };
                let was_asleep = record.asleep;
                let Some(runtime) = inner.runtime.get_mut(&other) else {
                    if was_asleep {
                        asleep.push((other, Vec::new()));
                    }
                    continue;
                };
                // Its policy has decided to stop it and the record may not say so yet: the wake waits for its lock.
                let going = runtime
                    .service
                    .as_ref()
                    .is_some_and(|s| s.state() == ServiceState::Asleep);
                if was_asleep || going {
                    let heard = runtime.listening.as_ref();
                    let ports = heard.map(|(h, _)| h.open.clone()).unwrap_or_default();
                    asleep.push((other, ports));
                } else if runtime.frozen {
                    frozen.push(other);
                } else if let Some(service) = runtime.service.as_mut() {
                    // One the policy is freezing right now: the freeze finds this and takes itself back.
                    let _ = service.activity(now_ms());
                    awake.push(other);
                }
            }
            (asleep, frozen, awake, kept)
        };
        for other in awake {
            self.tell_use(&other);
        }
        for other in frozen {
            if let Err(why) = self.touch_running(&other) {
                eprintln!("waking {other} for its neighbour {id}: {}", why.message);
            }
        }
        for (other, ports) in asleep {
            match self.wake_sleeper(&other, by, self.clock.now()) {
                Ok(()) => self.wait_listening(&other, &Awaited::of(&ports, &self.declared(&other))),
                Err(why) => eprintln!("waking {other} for its neighbour {id}: {}", why.message),
            }
        }
        kept
    }

    /// Keeps `id` and `others` up for a use of `id`, if there is something to wait for: with everything up already
    /// (nearly every connection) nothing is noted.
    fn keep(self: &Arc<Self>, inner: &mut Inner<F>, id: &str, others: &[String]) -> Kept<F> {
        let sleeps = |inner: &Inner<F>, id: &str| {
            let asleep = inner.store.containers.get(id).is_some_and(|c| c.asleep);
            let service = inner.runtime.get(id).and_then(|r| r.service.as_ref());
            asleep || service.is_some_and(|s| s.state() == ServiceState::Asleep)
        };
        let mut ids = Vec::new();
        if !others.is_empty() && (sleeps(inner, id) || others.iter().any(|o| sleeps(inner, o))) {
            ids.push(id.to_owned());
            ids.extend_from_slice(others);
        }
        for id in &ids {
            inner.runtime.entry(id.clone()).or_default().wanted += 1;
        }
        Kept {
            engine: Arc::clone(self),
            ids,
        }
    }

    /// The TCP ports `id` says it serves: exposed by its image or itself, or published.
    fn declared(&self, id: &str) -> Vec<u16> {
        let mut ports = self.exposed(id, Protocol::Tcp);
        let inner = self.lock();
        let bound = inner.runtime.get(id).map(|r| r.bound.as_slice());
        let published = bound.unwrap_or_default().iter();
        ports.extend(
            published
                .filter(|p| p.protocol == Protocol::Tcp)
                .map(|p| p.container_port),
        );
        ports
    }

    /// Waits until `id` listens where it did before ([`Awaited`]), for at most [`NEIGHBOUR_PATIENCE`]; the log says
    /// what was still missing then.
    fn wait_listening(&self, id: &str, awaited: &Awaited) {
        let until = Instant::now() + NEIGHBOUR_PATIENCE;
        let mut rest_until = None;
        while !awaited.sure.is_empty() {
            let agent = {
                let inner = self.lock();
                let up = inner.runtime.get(id).is_some_and(|r| r.ticket.is_some());
                inner.agent.clone().filter(|_| up)
            };
            let Some(heard) = agent.and_then(|a| super::listening::ask(&*a, id)) else {
                return;
            };
            let missing = |ports: &[u16]| -> Vec<u16> {
                let absent = ports.iter().filter(|p| !heard.open.contains(p));
                absent.copied().collect()
            };
            let (sure, perhaps) = (missing(&awaited.sure), missing(&awaited.perhaps));
            let now = Instant::now();
            if sure.is_empty() {
                let rest_until = *rest_until.get_or_insert(now + PERHAPS_PATIENCE);
                if perhaps.is_empty() || now >= rest_until {
                    return;
                }
            }
            if now >= until {
                let secs = NEIGHBOUR_PATIENCE.as_secs();
                eprintln!(
                    "{id} was woken for a neighbour and does not listen on {sure:?} again after {secs} s"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Awaited;

    /// Heard before, declared; and what is waited for: surely, for a moment after those.
    type Row<'a> = (&'a [u16], &'a [u16], &'a [u16], &'a [u16]);

    #[test]
    fn the_ports_a_woken_neighbour_is_waited_for() {
        let table: [Row<'_>; 6] = [
            (&[], &[5432], &[], &[]),
            (&[5432], &[5432], &[5432], &[]),
            // Not declared, and no port the kernel gives out: somebody chose it.
            (&[3000, 9229], &[3000], &[3000, 9229], &[]),
            (&[5432, 41_873], &[5432], &[5432], &[41_873]),
            (&[3000, 50_051], &[3000, 50_051], &[3000, 50_051], &[]),
            // Nothing else to go by.
            (&[50_051], &[], &[50_051], &[]),
        ];
        for (heard, declared, sure, perhaps) in table {
            let expected = Awaited {
                sure: sure.to_vec(),
                perhaps: perhaps.to_vec(),
            };
            assert_eq!(
                Awaited::of(heard, declared),
                expected,
                "{heard:?}, {declared:?}"
            );
        }
    }
}
