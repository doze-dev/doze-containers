//! Containers on a network of their own making (`docker network create`, a Compose project's) reach each other by
//! name. A sleeper is on no network: its process has ended, so nobody can resolve it, and nothing a neighbour does
//! can wake it. So the containers that share such a network, directly or through others, sleep and wake together:
//!
//! - none of them is put to sleep while another is in use, is still within its own idle time, or never sleeps;
//! - a use of any of them is a use of all of them: the frozen are thawed, every idle clock starts again, and the
//!   sleepers are woken (`peers/order.rs`), each waited for until it is back (`peers/back.rs`), then the used container,
//!   then those whose labels say that they depend on it;
//! - while such a wake is under way none of them freezes or sleeps ([`Kept`]), however short its own idle time: what was
//!   woken first is still up when what needs it runs.
//!
//! The default bridge has no names and is not such a network. A doze stack's containers (its daemon says when they
//! sleep) and the builder are left out.

use std::collections::BTreeSet;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_policy::{SECOND, ServiceState};
use doze_containers_proto::control::Sleep;
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, NetworkMode};

use super::{Came, Engine, Inner, Trigger};
use crate::state::{ContainerRecord, Phase};
use crate::util::now_ms;

mod back;
mod order;

pub(super) use back::Returning;

/// How soon a container held awake by a neighbour is looked at again, at the latest.
const LOOK_AGAIN: u64 = 5 * SECOND;
/// How long the engine's stop waits for the starts under way: a VM that boots, and a process that begins.
const STARTS_END: Duration = Duration::from_secs(20);
/// How soon, at the earliest.
const LOOK_SOONEST: u64 = 200;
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

/// What is left to do once a use that woke its container is served: that container is seen back, and the sleepers that
/// depend on it are woken.
struct After {
    /// The container that is used.
    used: String,
    /// Whether it slept.
    slept: bool,
    /// Those that depend on it, in order.
    sleepers: Vec<String>,
    by: Trigger,
    came: Came,
}

/// The group of a use that wakes some of it, kept up until this is dropped: when the use has its container running. What
/// is left then ([`After`]) is done on a thread of its own, for the use does not need it; and the group is kept until
/// that is done too.
#[must_use]
pub(super) struct Kept<F: Fs> {
    engine: Arc<Engine<F>>,
    ids: Vec<String>,
    after: Option<After>,
}

impl<F: Fs> Kept<F> {
    fn let_go(&self) {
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

impl<F: Fs> Drop for Kept<F> {
    fn drop(&mut self) {
        let left = |after: &After| after.slept || !after.sleepers.is_empty();
        let Some(after) = self.after.take().filter(left) else {
            return self.let_go();
        };
        let kept = Self {
            engine: Arc::clone(&self.engine),
            ids: std::mem::take(&mut self.ids),
            after: None,
        };
        // Not spawned, the closure is dropped, and what it keeps with it: they sleep on until they are used.
        let _ = std::thread::Builder::new()
            .name("wake-after".into())
            .stack_size(512 * 1024)
            .spawn(move || kept.engine.wake_after(&after, &kept.ids));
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
    /// neighbour is woken under its own lock, one at a time, and those that `id` was made to use ([`order`]) are waited
    /// for until they are back ([`Engine::wait_back`]). A neighbour that will not wake is said in the log and
    /// does not fail the use. What it answers is held until the use has its own container running.
    pub(super) fn rouse_group(self: &Arc<Self>, id: &str, by: Trigger, came: Came) -> Kept<F> {
        let (before, frozen, awake, kept) = {
            let mut inner = self.lock();
            let others = group(&inner, id);
            let mut down = Vec::new();
            let mut frozen = Vec::new();
            let mut awake = Vec::new();
            for other in &others {
                if is_down(&inner, other) {
                    down.push(other.clone());
                    continue;
                }
                let Some(runtime) = inner.runtime.get_mut(other) else {
                    continue;
                };
                if runtime.frozen {
                    frozen.push(other.clone());
                } else if let Some(service) = runtime.service.as_mut() {
                    // One the policy is freezing right now: the freeze finds this and takes itself back.
                    let _ = service.activity(now_ms());
                    awake.push(other.clone());
                }
            }
            let mut kept = Kept {
                engine: Arc::clone(self),
                ids: Vec::new(),
                after: None,
            };
            // With everything up already (nearly every connection) nothing is noted.
            let used_down = is_asleep(&inner, id);
            if !others.is_empty() && (!down.is_empty() || used_down) {
                for other in &down {
                    back::unknown(&mut inner, other);
                }
                back::unknown(&mut inner, id);
                let (before, after) = order::around(&inner, id, &others);
                kept.ids = others;
                kept.ids.push(id.to_owned());
                for id in &kept.ids {
                    inner.runtime.entry(id.clone()).or_default().wanted += 1;
                }
                let of = |all: Vec<String>| -> Vec<String> {
                    all.into_iter().filter(|o| down.contains(o)).collect()
                };
                kept.after = Some(After {
                    used: id.to_owned(),
                    slept: used_down,
                    sleepers: of(after),
                    by,
                    came,
                });
                down = of(before);
            } else if others.is_empty()
                && let Some(runtime) = inner.runtime.get_mut(id)
            {
                // Nobody will wait for it.
                runtime.returning = None;
            }
            (down, frozen, awake, kept)
        };
        for other in awake {
            self.tell_use(&other);
        }
        for other in frozen {
            if let Err(why) = self.touch_running(&other) {
                eprintln!("waking {other} for its neighbour {id}: {}", why.message);
            }
        }
        if let Some(after) = &kept.after {
            self.wake_before(after, &before, &kept.ids);
        }
        kept
    }

    /// Wakes the sleepers among `before`, each once the last one is back. One that neither the used container nor another
    /// of them is known to need gets only a moment for its health check, which may be asking the used container itself.
    fn wake_before(self: &Arc<Self>, after: &After, before: &[String], ids: &[String]) {
        let (id, came) = (&after.used, after.came);
        if before.is_empty() {
            return;
        }
        let needed: BTreeSet<String> = {
            let inner = self.lock();
            let all = before.iter().chain([id]);
            all.flat_map(|other| order::needs(&inner, other, ids))
                .collect()
        };
        for other in before {
            match self.wake_sleeper(other, after.by, self.came(), &|inner| came.holds(inner)) {
                Ok(true) => self.wait_back(other, needed.contains(other)),
                // The use itself is refused then.
                Ok(false) => return,
                Err(why) => eprintln!("waking {other} for its neighbour {id}: {}", why.message),
            }
        }
    }

    /// Sees the used container back, then wakes those that depend on it, each once all it needs is back. Not if its own
    /// wake failed; and no more of them once it is stopped or started again (nobody waits for them, and they would run
    /// without what they need), or the engine is asked to stop (its VM would boot again). That is asked under the lock of
    /// the container to wake.
    fn wake_after(self: &Arc<Self>, after: &After, ids: &[String]) {
        let id = &after.used;
        let run = self.lock().runtime.get(id).map(|r| r.generation);
        let goes_on = |inner: &Inner<F>| {
            let record = inner.store.containers.get(id);
            after.came.holds(inner)
                && record.is_some_and(|c| c.phase == Phase::Running && !c.asleep)
                && inner.runtime.get(id).map(|r| r.generation) == run
        };
        if !goes_on(&self.lock()) {
            return;
        }
        self.wait_back(id, true);
        for other in &after.sleepers {
            let needs = order::needs(&self.lock(), other, ids);
            for need in &needs {
                self.wait_back(need, true);
            }
            match self.wake_sleeper(other, after.by, self.came(), &goes_on) {
                Ok(true) => self.wait_back(other, true),
                Ok(false) => return,
                Err(why) => eprintln!("waking {other}, which uses {id}: {}", why.message),
            }
        }
    }

    /// Lets every wake and start under way end, so that what is up is up: a wake holds its container's lock, and starts are
    /// counted (waited for [`STARTS_END`] at most: one that a new use asked for is among them). For the engine's stop,
    /// which then stops what they woke; [`Inner::stops`] was counted before, so that no other begins but for a new use.
    /// One whose process is still ending for its sleep is not waited for: that takes its time, which the stop spends on the
    /// others (`Engine::sleeps_end` comes after them).
    pub(super) fn wakes_end(&self) {
        let waking: Vec<String> = {
            let inner = self.lock();
            let waking = inner.runtime.iter().filter(|(_, r)| r.waking.is_some());
            waking.map(|(id, _)| id.clone()).collect()
        };
        for id in waking {
            let lock = self.container_lock(&id);
            drop(lock.lock().unwrap_or_else(PoisonError::into_inner));
        }
        let starts = |inner: &mut Inner<F>| inner.starting > 0;
        let _ = self
            .changed
            .wait_timeout_while(self.lock(), STARTS_END, starts);
    }
}

/// Whether `id` sleeps, or its policy has decided to stop it and the record may not say so yet (its wake waits for its
/// lock).
fn is_asleep<F: Fs>(inner: &Inner<F>, id: &str) -> bool {
    let service = inner.runtime.get(id).and_then(|r| r.service.as_ref());
    inner.store.containers.get(id).is_some_and(|c| c.asleep)
        || service.is_some_and(|s| s.state() == ServiceState::Asleep)
}

/// Whether a use of a neighbour has to wait for `id` to be back: it is asleep, or was woken and nobody has seen it back
/// yet.
fn is_down<F: Fs>(inner: &Inner<F>, id: &str) -> bool {
    is_asleep(inner, id) || inner.runtime.get(id).is_some_and(|r| r.returning.is_some())
}
