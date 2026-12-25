//! Things to do later: restarts after their back-off, health probes, the VM's warm window.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

type Task = Box<dyn FnOnce() + Send>;

struct Entry {
    at: Instant,
    order: u64,
    task: Task,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.order) == (other.at, other.order)
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Entry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.at, self.order).cmp(&(other.at, other.order))
    }
}

/// A queue of tasks by time, and the thread that runs them, which ends when this is dropped.
#[derive(Default)]
pub struct Timers {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Queue {
    due: BinaryHeap<Reverse<Entry>>,
    made: u64,
    over: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    /// How many tasks have been run, each on a thread of its own: what the engine's timers have cost so far.
    run: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for Timers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timers").finish_non_exhaustive()
    }
}

impl Drop for Timers {
    fn drop(&mut self) {
        self.end();
    }
}

impl Timers {
    /// A queue with its thread started.
    #[must_use]
    pub fn start() -> Self {
        let timers = Self::default();
        let runner = Arc::clone(&timers.shared);
        let _ = std::thread::Builder::new()
            .name("timers".into())
            .stack_size(128 * 1024)
            .spawn(move || runner.run());
        timers
    }

    /// Ends its thread; what was still to run is dropped.
    pub(crate) fn end(&self) {
        let left = {
            let mut queue = self.shared.lock();
            queue.over = true;
            std::mem::take(&mut queue.due)
        };
        self.shared.changed.notify_all();
        // Not under the lock: a task may hold the last of what holds this queue.
        drop(left);
    }

    /// How many tasks this queue has run since it started.
    #[must_use]
    pub fn tasks_run(&self) -> u64 {
        self.shared.run.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Runs `task` on a thread of its own after `delay`.
    pub fn after(&self, delay: Duration, task: impl FnOnce() + Send + 'static) {
        let mut queue = self.shared.lock();
        if queue.over {
            return;
        }
        queue.made += 1;
        let order = queue.made;
        queue.due.push(Reverse(Entry {
            at: Instant::now() + delay,
            order,
            task: Box::new(task),
        }));
        drop(queue);
        self.shared.changed.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self) {
        let mut queue = self.lock();
        while !queue.over {
            let now = Instant::now();
            let wait = match queue.due.peek() {
                Some(Reverse(next)) if next.at <= now => None,
                Some(Reverse(next)) => Some(next.at - now),
                None => Some(Duration::from_secs(3600)),
            };
            if let Some(wait) = wait {
                queue = self
                    .changed
                    .wait_timeout(queue, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                continue;
            }
            if let Some(Reverse(entry)) = queue.due.pop() {
                self.run.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = std::thread::Builder::new()
                    .name("timer-task".into())
                    .stack_size(512 * 1024)
                    .spawn(entry.task);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::eventually;

    #[test]
    fn its_thread_ends_with_it_and_runs_nothing_more() {
        let timers = Timers::start();
        let (tx, rx) = std::sync::mpsc::channel();
        let late = tx.clone();
        timers.after(Duration::ZERO, move || tx.send(1).unwrap());
        assert_eq!(rx.recv(), Ok(1));
        timers.after(Duration::from_secs(3600), move || late.send(2).unwrap());
        let shared = Arc::downgrade(&timers.shared);
        drop(timers);
        eventually("its thread is over", || shared.strong_count() == 0);
        assert!(rx.recv().is_err(), "what was still to come went with it");
    }
}
