//! Work that two pulls may need at the same moment, done once: a layer's download, a layer's conversion. Whoever
//! claims it first does it; another waits for the claim to go, and then looks whether the work is there.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// Whether a pull was told to stop, shared by what it holds: a claim or a turn of a stopped pull holds nobody up,
/// though its threads may still wait for a registry that does not answer.
pub(crate) type Stopped = Arc<AtomicBool>;

/// The work under way, by what it is.
#[derive(Debug, Default)]
pub(crate) struct Once {
    held: Mutex<BTreeMap<String, Stopped>>,
    let_go: Condvar,
}

/// Some work claimed, until it is dropped.
#[derive(Debug)]
pub(crate) struct Claim {
    once: Arc<Once>,
    what: String,
    owner: Stopped,
}

impl Once {
    /// Claims `what`, once nobody else has it. `None` if `owner` was told to stop meanwhile.
    pub(crate) fn claim(self: &Arc<Self>, what: &str, owner: &Stopped) -> Option<Claim> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let taken = |held: &mut BTreeMap<String, Stopped>| {
            let by = held.get(what);
            by.is_some_and(|by| !by.load(Ordering::Relaxed)) && !owner.load(Ordering::Relaxed)
        };
        let mut held = self
            .let_go
            .wait_while(held, taken)
            .unwrap_or_else(PoisonError::into_inner);
        if owner.load(Ordering::Relaxed) {
            return None;
        }
        held.insert(what.to_owned(), Arc::clone(owner));
        Some(Claim {
            once: Arc::clone(self),
            what: what.to_owned(),
            owner: Arc::clone(owner),
        })
    }

    /// A pull was told to stop: those that wait look again.
    pub(super) fn look_again(&self) {
        drop(self.held.lock().unwrap_or_else(PoisonError::into_inner));
        self.let_go.notify_all();
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut held = self
            .once
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Not if a stopped pull's claim was taken over.
        if held
            .get(&self.what)
            .is_some_and(|by| Arc::ptr_eq(by, &self.owner))
        {
            held.remove(&self.what);
        }
        drop(held);
        self.once.let_go.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::joined;

    #[test]
    fn a_second_claim_waits_for_the_first_and_a_stopped_owner_holds_nobody() {
        let once = Arc::new(Once::default());
        let (one, two) = (Stopped::default(), Stopped::default());
        let first = once.claim("a", &one).unwrap();
        drop(once.claim("b", &two).unwrap());
        let next = {
            let (once, two) = (Arc::clone(&once), Arc::clone(&two));
            std::thread::spawn(move || once.claim("a", &two))
        };
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!next.is_finished());
        one.store(true, Ordering::Relaxed);
        once.look_again();
        let second = joined(next, "the claim of a stopped pull is free").unwrap();
        // The stopped one's end leaves the claim that was taken over.
        drop(first);
        let three = Stopped::default();
        let third = {
            let (once, three) = (Arc::clone(&once), Arc::clone(&three));
            std::thread::spawn(move || once.claim("a", &three).is_none())
        };
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!third.is_finished());
        three.store(true, Ordering::Relaxed);
        once.look_again();
        assert!(joined(third, "a waiter that is stopped"), "it gets nothing");
        drop(second);
        assert!(once.held.lock().unwrap().is_empty());
    }
}
