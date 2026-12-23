//! Containers on a network of their own making (`docker network create`, a Compose project's) reach each other by
//! name. A sleeper is on no network: its process has ended, so nobody can resolve it, and nothing a neighbour does
//! can wake it. So the containers that share such a network, directly or through others, sleep and wake together:
//!
//! - none of them is put to sleep while another is in use, is still within its own idle time, or never sleeps;
//! - a use of any of them is a use of all of them: the sleepers are started first (and waited for until they listen
//!   again), the frozen thawed, and every idle clock starts again.
//!
//! The default bridge has no names and is not such a network. A doze stack's containers (its daemon says when they
//! sleep) and the builder are left out.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_policy::{SECOND, ServiceState};
use doze_containers_proto::control::Sleep;
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, NetworkMode};

use super::{Engine, Inner, Trigger};
use crate::state::{ContainerRecord, Phase};
use crate::util::now_ms;

/// How soon a container held awake by a neighbour is looked at again, at the latest.
const LOOK_AGAIN: u64 = 5 * SECOND;
/// How soon, at the earliest.
const LOOK_SOONEST: u64 = 200;
/// How long a use waits for a woken neighbour to listen where it listened before.
const NEIGHBOUR_PATIENCE: Duration = Duration::from_secs(10);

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

/// Until when the group keeps `id` awake: `None` if it may sleep now.
pub(super) fn held_until<F: Fs>(inner: &Inner<F>, id: &str, now: u64) -> Option<u64> {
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
            let exec = inner
                .execs
                .values()
                .any(|e| e.container == *other && e.in_use());
            let starting = runtime.ready.setting_up() > 0 || runtime.waking.is_some();
            if runtime.carrying > 0 || exec || starting {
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
    /// does not fail the use.
    pub(super) fn rouse_group(self: &Arc<Self>, id: &str, by: Trigger) {
        let (asleep, frozen, awake) = {
            let mut inner = self.lock();
            let mut asleep = Vec::new();
            let mut frozen = Vec::new();
            let mut awake = Vec::new();
            for other in group(&inner, id) {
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
                    let _ = service.activity(now_ms());
                    awake.push(other);
                }
            }
            (asleep, frozen, awake)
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
            match self.wake_sleeper(&other, by) {
                Ok(()) => self.wait_listening(&other, &ports),
                Err(why) => eprintln!("waking {other} for its neighbour {id}: {}", why.message),
            }
        }
    }

    /// Waits until `id` listens on each of `ports` again, for at most [`NEIGHBOUR_PATIENCE`].
    fn wait_listening(&self, id: &str, ports: &[u16]) {
        let until = Instant::now() + NEIGHBOUR_PATIENCE;
        while !ports.is_empty() && Instant::now() < until {
            let agent = {
                let inner = self.lock();
                let up = inner.runtime.get(id).is_some_and(|r| r.ticket.is_some());
                inner.agent.clone().filter(|_| up)
            };
            let Some(heard) = agent.and_then(|a| super::listening::ask(&*a, id)) else {
                return;
            };
            if ports.iter().all(|p| heard.open.contains(p)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
