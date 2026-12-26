//! What a process printed while nobody was connected to its stream, up to a bound.
//!
//! The engine daemon exits when it is idle and comes back, and its stream connections go with it; a container
//! keeps running and keeps printing. Each stream holds the latest [`BOUND`] bytes of output for whoever connects
//! next. Past the bound the oldest output is thrown away, whole frames at a time, and counted: the count is in
//! the `list` answer while the process runs and in its `exited` event. With a connection attached, or before the
//! first has come, nothing is thrown away: the process is held back by its own pipe, as under any reader.

use std::collections::VecDeque;

/// The most output held per stream while no connection is attached: 1 MiB.
pub const BOUND: usize = 1 << 20;

/// Frames waiting for a connection.
#[derive(Debug)]
pub struct Backlog {
    frames: VecDeque<(Vec<u8>, usize)>,
    bytes: usize,
    bound: usize,
    dropped: u64,
}

impl Default for Backlog {
    fn default() -> Self {
        Self::new(BOUND)
    }
}

impl Backlog {
    /// An empty backlog that holds at most `bound` bytes (and always its newest frame, whatever its size).
    #[must_use]
    pub fn new(bound: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            bytes: 0,
            bound,
            dropped: 0,
        }
    }

    /// Adds a frame as it will go on the wire; `payload` is how many of its bytes are the process's output (a
    /// frame's header is not output).
    pub fn push(&mut self, frame: Vec<u8>, payload: usize) {
        self.bytes += frame.len();
        self.frames.push_back((frame, payload));
    }

    /// Whether as much is held as may be.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.bytes >= self.bound
    }

    /// Throws frames away from the front, and counts them, until the bound holds.
    pub fn shed(&mut self) {
        while self.bytes > self.bound && self.frames.len() > 1 {
            if let Some((old, payload)) = self.frames.pop_front() {
                self.bytes -= old.len();
                self.dropped += u64::try_from(payload).unwrap_or(u64::MAX);
            }
        }
    }

    /// Takes the oldest frame, to write it to a connection, with how many of its bytes are output.
    pub fn pop(&mut self) -> Option<(Vec<u8>, usize)> {
        let (frame, payload) = self.frames.pop_front()?;
        self.bytes -= frame.len();
        Some((frame, payload))
    }

    /// Puts back, at the front, a frame that was taken and could not be written (the connection broke under
    /// it): it waits for the next connection like the rest. It is never dropped to make room.
    pub fn put_back(&mut self, frame: Vec<u8>, payload: usize) {
        self.bytes += frame.len();
        self.frames.push_front((frame, payload));
    }

    /// Bytes held.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        u64::try_from(self.bytes).unwrap_or(u64::MAX)
    }

    /// Bytes of output thrown away so far.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Whether nothing is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_oldest_output_goes_first_and_is_counted() {
        let mut backlog = Backlog::new(20);
        for n in 0..5u8 {
            // 8 bytes on the wire, 6 of them output.
            backlog.push(vec![n; 8], 6);
        }
        assert!(
            backlog.is_full() && backlog.dropped() == 0,
            "nothing goes unasked"
        );
        backlog.shed();
        assert_eq!(
            (backlog.bytes(), backlog.dropped()),
            (16, 18),
            "two frames fit; three were dropped"
        );
        assert_eq!(backlog.pop().unwrap(), (vec![3; 8], 6));
        assert_eq!(backlog.pop().unwrap().0, [4; 8]);
        assert!(backlog.pop().is_none() && backlog.is_empty());
        assert_eq!(backlog.bytes(), 0);
        // One frame larger than the bound is still kept: the newest output is never the one thrown away.
        backlog.push(vec![9; 100], 100);
        backlog.shed();
        assert_eq!((backlog.bytes(), backlog.dropped()), (100, 18));
        backlog.push(vec![1; 4], 4);
        backlog.shed();
        assert_eq!((backlog.bytes(), backlog.dropped()), (4, 118));
        let (frame, payload) = backlog.pop().unwrap();
        backlog.put_back(frame, payload);
        assert_eq!(
            (backlog.bytes(), backlog.dropped()),
            (4, 118),
            "a frame put back is not lost"
        );
        assert_eq!(backlog.pop().unwrap().0, [1; 4]);
        assert_eq!(Backlog::default().bound, 1 << 20);
    }

    proptest! {
        #[test]
        fn nothing_is_lost_uncounted_and_the_bound_holds(sizes in proptest::collection::vec(1usize..400, 0..200), bound in 1usize..2000) {
            let mut backlog = Backlog::new(bound);
            let mut total = 0u64;
            for (n, size) in sizes.iter().enumerate() {
                backlog.push(vec![(n % 251) as u8; *size], *size);
                backlog.shed();
                total += *size as u64;
                prop_assert!(backlog.bytes() <= bound as u64 || backlog.frames.len() == 1);
            }
            let mut held = 0u64;
            let mut last = None;
            while let Some((frame, _)) = backlog.pop() {
                held += frame.len() as u64;
                last = Some(frame);
            }
            prop_assert_eq!(held + backlog.dropped(), total);
            // What is kept is the end of what was pushed.
            if let (Some(frame), Some(size)) = (last, sizes.last()) {
                prop_assert_eq!(frame.len(), *size);
            }
        }
    }
}
