//! Containers on a network of their own making (`docker network create`, a Compose project's) reach each other by
//! name. A sleeper is on no network: its process has ended, so nobody can resolve it, and nothing a neighbour does
//! can wake it. So the containers that share such a network, directly or through others, sleep and wake together:
//!
//! - none of them is put to sleep while another is in use, is still within its own idle time, or never sleeps;
//! - a use of any of them is a use of all of them: the frozen are thawed, every idle clock starts again, and the
//!   sleepers are woken, in the order they were made to use each other (`peers/order.rs`): first those the used
//!   container needs, each waited for until it is back (`peers/back.rs`), then that container, then those that need it;
//! - while such a wake is under way none of them freezes or sleeps ([`Kept`]), however short its own idle time: what was
//!   woken first is still up when what needs it runs.
//!
//! The default bridge has no names and is not such a network. A doze stack's containers (its daemon says when they
//! sleep) and the builder are left out.

use std::collections::BTreeSet;
use std::sync::Arc;

use doze_containers_policy::{SECOND, ServiceState};
use doze_containers_proto::control::Sleep;
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, NetworkMode};

use super::{Engine, Inner, Trigger};
use crate::state::{ContainerRecord, Phase};
use crate::util::now_ms;

mod back;
mod order;

pub(super) use back::Returning;

/// How soon a container held awake by a neighbour is looked at again, at the latest.
const LOOK_AGAIN: u64 = 5 * SECOND;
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

/// The group of a use that wakes some of it, kept up until this is dropped: when the use has its container running. Then
/// those made to use that container are woken, on a thread of their own, for the use does not need them; and the group
/// is kept until they are up too.
#[must_use]
pub(super) struct Kept<F: Fs> {
    engine: Arc<Engine<F>>,
    ids: Vec<String>,
    /// The container that is used, and the sleepers to wake after it, in order.
    after: Option<(String, Vec<String>, Trigger)>,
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
        let Some((used, after, by)) = self.after.take() else {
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
            .spawn(move || kept.engine.wake_after(&used, &after, by));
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
    pub(super) fn rouse_group(self: &Arc<Self>, id: &str, by: Trigger) -> Kept<F> {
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
            if !others.is_empty() && (!down.is_empty() || is_down(&inner, id)) {
                let (before, after) = order::around(&inner, id, &others);
                kept.ids = others;
                kept.ids.push(id.to_owned());
                for id in &kept.ids {
                    inner.runtime.entry(id.clone()).or_default().wanted += 1;
                }
                let of = |all: Vec<String>| -> Vec<String> {
                    all.into_iter().filter(|o| down.contains(o)).collect()
                };
                let after = of(after);
                kept.after = (!after.is_empty()).then(|| (id.to_owned(), after, by));
                down = of(before);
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
        self.wake_each(id, &before, by);
        kept
    }

    fn wake_each(self: &Arc<Self>, id: &str, others: &[String], by: Trigger) {
        for other in others {
            match self.wake_sleeper(other, by, self.clock.now()) {
                Ok(()) => self.wait_back(other),
                Err(why) => eprintln!("waking {other} for its neighbour {id}: {}", why.message),
            }
        }
    }

    /// Wakes the sleepers `after`, which were made to use `id`, once `id` is back; not if its own wake failed.
    fn wake_after(self: &Arc<Self>, id: &str, after: &[String], by: Trigger) {
        let up = self
            .inspect(id)
            .is_ok_and(|c| c.phase == Phase::Running && !c.asleep);
        if up {
            self.wait_back(id);
            self.wake_each(id, after, by);
        }
    }
}

/// Whether a use has to wait for `id` to be back: it is asleep, its policy has decided to stop it and the record may not
/// say so yet (its wake waits for its lock), or it was woken and nobody has seen it back yet.
fn is_down<F: Fs>(inner: &Inner<F>, id: &str) -> bool {
    let asleep = inner.store.containers.get(id).is_some_and(|c| c.asleep);
    asleep
        || inner.runtime.get(id).is_some_and(|r| {
            let going = r.service.as_ref();
            r.returning.is_some() || going.is_some_and(|s| s.state() == ServiceState::Asleep)
        })
}
