//! Things to do later: restarts after their back-off, health probes, the VM's warm window.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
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

/// A queue of tasks by time, and the thread that runs them.
#[derive(Default)]
pub struct Timers {
    queue: Mutex<(BinaryHeap<Reverse<Entry>>, u64)>,
    changed: Condvar,
    /// How many tasks have been run, each on a thread of its own: what the engine's timers have cost so far.
    run: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for Timers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timers").finish_non_exhaustive()
    }
}

impl Timers {
    /// A queue with its thread started.
    #[must_use]
    pub fn start() -> Arc<Self> {
        let timers = Arc::new(Self::default());
        let runner = Arc::clone(&timers);
        let _ = std::thread::Builder::new()
            .name("timers".into())
            .stack_size(128 * 1024)
            .spawn(move || runner.run());
        timers
    }

    /// How many tasks this queue has run since it started.
    #[must_use]
    pub fn tasks_run(&self) -> u64 {
        self.run.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Runs `task` on a thread of its own after `delay`.
    pub fn after(&self, delay: Duration, task: impl FnOnce() + Send + 'static) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.1 += 1;
        let order = queue.1;
        queue.0.push(Reverse(Entry {
            at: Instant::now() + delay,
            order,
            task: Box::new(task),
        }));
        drop(queue);
        self.changed.notify_all();
    }

    fn run(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let now = Instant::now();
            let wait = match queue.0.peek() {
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
            if let Some(Reverse(entry)) = queue.0.pop() {
                self.run.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = std::thread::Builder::new()
                    .name("timer-task".into())
                    .stack_size(512 * 1024)
                    .spawn(entry.task);
            }
        }
    }
}
