//! How many images are pulled at once: a few in all, and fewer from one registry, so that a registry that does
//! not answer never holds the pulls from another.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::once::Stopped;

/// The most images pulled at once. Each has up to four downloads (`Config::pull_workers`) and one conversion under
/// way, and the memory for them (docs/port/containers/WEIGHT.md, "Pulls side by side").
pub(crate) const AT_ONCE: usize = 6;
/// The most of them from one registry.
pub(crate) const FROM_ONE: usize = 3;

#[derive(Debug, Default)]
struct Queue {
    /// Each pull under way: its registry, and whether it was told to stop.
    running: Vec<(String, Stopped)>,
    /// Those that wait, the first to ask first: a number and a registry.
    waiting: Vec<(u64, String)>,
    next: u64,
}

impl Queue {
    /// Whether one more may begin from `registry`.
    fn has_room(&self, registry: &str) -> bool {
        let live = || {
            let live = |(_, stopped): &&(String, Stopped)| !stopped.load(Ordering::Relaxed);
            self.running.iter().filter(live)
        };
        live().count() < AT_ONCE && live().filter(|(r, _)| r == registry).count() < FROM_ONE
    }

    /// Whose turn it is: the first that waits for a registry that has room.
    fn turn(&self) -> Option<u64> {
        let first = self.waiting.iter().find(|(_, r)| self.has_room(r));
        first.map(|(n, _)| *n)
    }
}

/// The pulls under way and those that wait.
#[derive(Debug, Default)]
pub(crate) struct Turns {
    queue: Mutex<Queue>,
    changed: Condvar,
}

/// A pull's turn, until it is dropped.
#[derive(Debug)]
pub(crate) struct Turn<'a> {
    turns: &'a Turns,
    owner: Stopped,
}

impl Turns {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a pull's turn with `registry`. `None` if it was told to stop meanwhile.
    pub(crate) fn wait(&self, registry: &str, owner: &Stopped) -> Option<Turn<'_>> {
        let mut queue = self.queue();
        let mine = queue.next;
        queue.next += 1;
        queue.waiting.push((mine, registry.to_owned()));
        let stopped = || owner.load(Ordering::Relaxed);
        let mut queue = self
            .changed
            .wait_while(queue, |q| q.turn() != Some(mine) && !stopped())
            .unwrap_or_else(PoisonError::into_inner);
        queue.waiting.retain(|(n, _)| *n != mine);
        let turn = (!stopped()).then(|| {
            queue.running.push((registry.to_owned(), Arc::clone(owner)));
            Turn {
                turns: self,
                owner: Arc::clone(owner),
            }
        });
        drop(queue);
        // The next in the queue may have room as well.
        self.changed.notify_all();
        turn
    }

    /// A pull was told to stop: those that wait look again.
    pub(super) fn look_again(&self) {
        drop(self.queue());
        self.changed.notify_all();
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut queue = self.turns.queue();
        queue
            .running
            .retain(|(_, owner)| !Arc::ptr_eq(owner, &self.owner));
        drop(queue);
        self.turns.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{eventually, joined};

    /// A registry that is full holds up its own next pull and no other registry's, and the bound on all of them
    /// holds up everyone's, first come, first served.
    #[test]
    fn a_full_registry_holds_up_its_own_pulls_only_and_a_stopped_pull_nobodys() {
        let turns = Arc::new(Turns::default());
        let one = Stopped::default();
        let mut held = vec![turns.wait("a", &one).unwrap()];
        for _ in 1..FROM_ONE {
            held.push(turns.wait("a", &Stopped::default()).unwrap());
        }
        let fourth = {
            let turns = Arc::clone(&turns);
            std::thread::spawn(move || turns.wait("a", &Stopped::default()).is_some())
        };
        eventually("it waits", || turns.queue().waiting.len() == 1);
        for n in FROM_ONE..AT_ONCE {
            let registry = format!("other{n}");
            held.push(turns.wait(&registry, &Stopped::default()).unwrap());
        }
        assert!(!turns.queue().has_room("another"), "the bound on them all");
        assert!(!fourth.is_finished());
        one.store(true, Ordering::Relaxed);
        turns.look_again();
        assert!(joined(fourth, "a stopped pull's place is free"));
        drop(held);
        let left = turns.queue();
        assert!(left.running.is_empty() && left.waiting.is_empty());
    }
}
