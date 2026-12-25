//! A request's cancel: a flag that a waiting thread sleeps on, and that wakes whatever else it is blocked in.
//!
//! A stream's thread used to look at a plain flag between short timed waits (five times a second for `events`,
//! ten for `stats`), for as long as a client was attached and with nothing happening. Here the cancel reaches
//! the waiter: a thread that only waits out an interval sleeps on [`Cancel::wait`], and one blocked in something
//! else (a channel's `recv`) registers with [`Cancel::then`] what unblocks it.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    set: bool,
    hooks: Vec<Hook>,
}

/// One request's cancel.
#[derive(Default)]
pub(crate) struct Cancel {
    state: Mutex<State>,
    changed: Condvar,
}

impl Cancel {
    /// Cancels the request: every waiter wakes, and every hook runs, once.
    pub(crate) fn cancel(&self) {
        let hooks = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.set = true;
            std::mem::take(&mut state.hooks)
        };
        self.changed.notify_all();
        for hook in hooks {
            hook();
        }
    }

    pub(crate) fn is_set(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set
    }

    /// Sleeps for `interval`, or until the cancel. Says whether the request is cancelled.
    pub(crate) fn wait(&self, interval: Duration) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, _) = self
            .changed
            .wait_timeout_while(state, interval, |s| !s.set)
            .unwrap_or_else(PoisonError::into_inner);
        state.set
    }

    /// Runs `hook` at the cancel, on the cancelling thread; at once if the request is cancelled already.
    pub(crate) fn then(&self, hook: impl FnOnce() + Send + 'static) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.set {
            drop(state);
            hook();
        } else {
            state.hooks.push(Box::new(hook));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use super::Cancel;

    #[test]
    fn a_cancel_wakes_a_waiter_at_once_and_runs_each_hook_once() {
        let cancel = Arc::new(Cancel::default());
        let ran = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&ran);
        cancel.then(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert!(!cancel.wait(Duration::from_millis(1)), "not cancelled yet");

        let waiter = Arc::clone(&cancel);
        let began = Instant::now();
        let waited = std::thread::spawn(move || waiter.wait(Duration::from_secs(60)));
        cancel.cancel();
        assert!(crate::testkit::joined(waited, "the waiter"));
        assert!(began.elapsed() < Duration::from_secs(30));

        cancel.cancel();
        let late = Arc::clone(&ran);
        cancel.then(move || {
            late.fetch_add(10, Ordering::Relaxed);
        });
        assert_eq!(
            ran.load(Ordering::Relaxed),
            11,
            "once each, a late one at once"
        );
        assert!(cancel.is_set());
    }
}
