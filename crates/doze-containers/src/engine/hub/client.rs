//! What a process printed and one attached client has not taken yet.
//!
//! While the process runs the queue is short, and whoever fills it waits: a client that does not read holds the process
//! back, as Docker's does. Once the process has ended the rest of its output is little, and is queued whole
//! ([`Feed::take_all`]): the client has it whenever it reads, and nothing of the container waits for that.

use std::collections::VecDeque;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Pieces a slow client may have waiting before the process is held back.
pub(super) const QUEUE: usize = 256;

#[derive(Default)]
struct State {
    waiting: VecDeque<Arc<[u8]>>,
    /// Nobody waits for room any more.
    all: bool,
    /// Nothing more will come, or nobody will take it.
    over: bool,
}

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, how: impl FnOnce(&mut State)) {
        how(&mut self.lock());
        self.changed.notify_all();
    }
}

/// The process's end of a client's queue. Dropped, the client's output is at its end.
pub(super) struct Feed(Arc<Queue>);

impl Feed {
    /// Queues a piece, once there is room. `false` when the client has left or its output was ended.
    pub(super) fn put(&self, piece: &Arc<[u8]>) -> bool {
        let full = |s: &mut State| s.waiting.len() >= QUEUE && !s.all && !s.over;
        let mut state = self
            .0
            .changed
            .wait_while(self.0.lock(), full)
            .unwrap_or_else(PoisonError::into_inner);
        if state.over {
            return false;
        }
        state.waiting.push_back(Arc::clone(piece));
        drop(state);
        self.0.changed.notify_all();
        true
    }

    /// Whether whatever comes from now on is queued at once.
    pub(super) fn take_all(&self, all: bool) {
        self.0.change(|state| state.all = all);
    }

    /// Nothing more comes, and whoever waits for room is let go. What is queued is still the client's.
    pub(super) fn end(&self) {
        self.0.change(|state| state.over = true);
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.end();
    }
}

/// A client's end of its queue: the process's output from when it was attached, in pieces, to its end. Dropped, the client
/// has left.
pub struct Output(Arc<Queue>);

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output").finish_non_exhaustive()
    }
}

impl Output {
    /// The next piece, waited for at most `patience`.
    ///
    /// # Errors
    /// `Timeout`; `Disconnected` when the output is at its end.
    pub fn recv_timeout(&self, patience: Duration) -> Result<Arc<[u8]>, RecvTimeoutError> {
        let empty = |s: &mut State| s.waiting.is_empty() && !s.over;
        let mut state = self
            .0
            .changed
            .wait_timeout_while(self.0.lock(), patience, empty)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        let (next, over) = (state.waiting.pop_front(), state.over);
        drop(state);
        self.0.changed.notify_all();
        next.ok_or(if over {
            RecvTimeoutError::Disconnected
        } else {
            RecvTimeoutError::Timeout
        })
    }
}

impl Iterator for Output {
    type Item = Arc<[u8]>;

    fn next(&mut self) -> Option<Self::Item> {
        let empty = |s: &mut State| s.waiting.is_empty() && !s.over;
        let mut state = self
            .0
            .changed
            .wait_while(self.0.lock(), empty)
            .unwrap_or_else(PoisonError::into_inner);
        let next = state.waiting.pop_front();
        drop(state);
        self.0.changed.notify_all();
        next
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.0.change(|state| {
            state.over = true;
            state.waiting.clear();
        });
    }
}

/// The two ends of a new client's queue.
pub(super) fn client() -> (Feed, Output) {
    let queue = Arc::new(Queue::default());
    (Feed(Arc::clone(&queue)), Output(queue))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::joined;

    fn piece(n: usize) -> Arc<[u8]> {
        Arc::from(n.to_string().as_bytes())
    }

    /// A queue that is full, and a thread that waits to put one piece more.
    fn full() -> (Arc<Feed>, Output, std::thread::JoinHandle<bool>) {
        let (feed, output) = client();
        for n in 0..QUEUE {
            assert!(feed.put(&piece(n)));
        }
        let feed = Arc::new(feed);
        let putting = Arc::clone(&feed);
        let put = std::thread::spawn(move || putting.put(&piece(QUEUE)));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!put.is_finished(), "a full queue holds the process back");
        (feed, output, put)
    }

    #[test]
    fn a_piece_waits_for_the_client_to_take_one() {
        let (_feed, mut output, put) = full();
        assert_eq!(output.next(), Some(piece(0)));
        assert!(joined(put, "the piece"));
    }

    #[test]
    fn once_the_process_has_ended_the_rest_is_queued_whole_and_all_of_it_read() {
        let (feed, output, put) = full();
        feed.take_all(true);
        assert!(joined(put, "the piece"));
        for n in QUEUE + 1..3 * QUEUE {
            assert!(feed.put(&piece(n)));
        }
        drop(feed);
        assert!(output.eq((0..3 * QUEUE).map(piece)));
    }

    #[test]
    fn the_end_lets_go_of_whoever_waits_and_leaves_the_client_what_is_queued() {
        let (feed, output, put) = full();
        feed.end();
        assert!(!joined(put, "the piece"));
        assert!(!feed.put(&piece(0)), "nothing after the end");
        assert_eq!(output.count(), QUEUE);
    }

    #[test]
    fn a_client_that_leaves_lets_go_of_whoever_waits() {
        let (_feed, output, put) = full();
        drop(output);
        assert!(!joined(put, "the piece"));
    }

    #[test]
    fn a_wait_for_a_piece_ends_with_its_patience_or_with_the_output() {
        let (feed, output) = client();
        let soon = Duration::from_millis(10);
        assert_eq!(output.recv_timeout(soon), Err(RecvTimeoutError::Timeout));
        assert!(feed.put(&piece(1)));
        drop(feed);
        assert_eq!(output.recv_timeout(soon), Ok(piece(1)));
        assert_eq!(
            output.recv_timeout(soon),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
