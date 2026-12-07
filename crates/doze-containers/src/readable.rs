//! Waiting for a Unix socket to have something to read, or its end, in `poll(2)` and not in the read itself.
//!
//! macOS now and then does not wake a `read` asleep on a Unix socket when the peer half-closes
//! (`shutdown(SHUT_WR)`) just as the read goes to sleep: the end is there, a second read finds it at once, and
//! the first sleeps on for as long as it is allowed to. Measured on bare socket pairs (write, then the
//! half-close, 3 to 6 pairs at a time): 3 ends missed in 240,000, and none in 240,000 when the peer closed
//! instead; `spikes/e0-containers/eofwake/` had 79 in 696,000 with 8 threads. `poll`, `select` and kqueue did not
//! miss one in 3,270,000 there. Linux wakes the read.
//!
//! So every read of a Unix socket whose peer may half-close while the read waits goes through [`wait`] first: a
//! client's connection ([`crate::serve`], `docker::http`, `control`, a connection taken over), and the socket
//! pair of `Framed::unix` ([`crate::framed`]). A read that sleeps through an end holds its thread and, for a client's
//! connection, the hold that keeps the daemon from its idle exit, for ever.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// Whether the waits are taken away (`DOZE_CONTAINERS_UNBOUNDED_READS`, read once): only to reproduce the hangs
/// they prevent.
pub(crate) fn unguarded() -> bool {
    static UNGUARDED: OnceLock<bool> = OnceLock::new();
    *UNGUARDED.get_or_init(|| std::env::var_os("DOZE_CONTAINERS_UNBOUNDED_READS").is_some())
}

/// Waits until `stream` has bytes to read or has ended, for at most `bound` (for ever without one). `false` when
/// the bound passed with nothing; a signal that interrupts the wait starts it again.
///
/// # Errors
/// `poll` failed.
pub fn wait(stream: &UnixStream, bound: Option<Duration>) -> io::Result<bool> {
    let limit = bound.map(|bound| Timespec {
        tv_sec: i64::try_from(bound.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(bound.subsec_nanos()),
    });
    loop {
        let mut fds = [PollFd::new(stream, PollFlags::IN)];
        match poll(&mut fds, limit.as_ref()) {
            Ok(0) => return Ok(false),
            Ok(_) => return Ok(true),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// [`wait`] with no bound, before a read that blocks: nothing if the waits are taken away, and a `poll` that
/// failed is left to the read to report.
pub fn before_read(stream: &UnixStream) {
    if !unguarded() {
        let _ = wait(stream, None);
    }
}

/// A Unix socket whose every read waits in `poll` first (see the module); writes go straight through.
#[derive(Debug)]
pub struct Waited(pub UnixStream);

impl Read for Waited {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        before_read(&self.0);
        self.0.read(buf)
    }
}

impl Write for Waited {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // WHY: tests

    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use super::{Waited, wait};

    #[test]
    fn nothing_to_read_is_the_bound_and_bytes_or_an_end_are_seen_at_once() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let began = Instant::now();
        assert!(!wait(&ours, Some(Duration::from_millis(30))).unwrap());
        assert!(began.elapsed() >= Duration::from_millis(30));
        (&theirs).write_all(b"x").unwrap();
        assert!(wait(&ours, Some(Duration::from_secs(30))).unwrap());
        let mut byte = [0u8; 1];
        assert_eq!((&ours).read(&mut byte).unwrap(), 1);
        // An end that is there with nobody left to announce it (the half-close came before the wait began, as it
        // does for a reader whose wake-up was lost): the wait sees the socket's state, it needs no event.
        theirs.shutdown(Shutdown::Write).unwrap();
        let began = Instant::now();
        assert!(wait(&ours, None).unwrap());
        assert_eq!(Waited(ours).read(&mut byte).unwrap(), 0);
        assert!(began.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_half_close_that_lands_during_the_wait_ends_it() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            theirs.shutdown(Shutdown::Write).unwrap();
            theirs
        });
        assert!(wait(&ours, Some(Duration::from_secs(30))).unwrap());
        assert_eq!((&ours).read(&mut [0u8; 1]).unwrap(), 0);
        drop(crate::testkit::joined(closer, "the half-close"));
    }
}
