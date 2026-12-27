//! Reading a Unix socket to its end, and ending a connection, as macOS needs both done.
//!
//! A `read` that goes to sleep on a Unix socket at the instant it is shut down is not woken on macOS (27.0): neither by
//! the peer's `shutdown`, for writing or both ways, nor by a `shutdown` of this very socket from another thread. The end
//! is there, a second read finds it at once, and the first sleeps for ever. The window is about a microsecond at the
//! read's start; a read that slept already is always woken, as is one that data or the peer's close comes to. A look
//! with a limit before the long read only moves the window. `poll` and kqueue missed none of millions. So [`read`]
//! never sleeps in the read, only in `poll`, with no limit of its own: nobody is woken to look.
//!
//! And `shutdown` both ways is refused there (`ENOTCONN`), on Unix sockets and TCP, once either direction has ended: a
//! peer that half-closed first then sees no end while any duplicate of the descriptor is open. [`end`] ends each way
//! by itself.
//!
//! Linux does neither. `tests/unix.rs` has the race itself, `spikes/e0-containers/eofwake` the first measurements.

use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, Shutdown, recv, shutdown};

/// Whether reads sleep in the read itself (`DOZE_CONTAINERS_UNBOUNDED_READS`, read once): only to reproduce the hangs.
fn unguarded() -> bool {
    static UNGUARDED: OnceLock<bool> = OnceLock::new();
    *UNGUARDED.get_or_init(|| std::env::var_os("DOZE_CONTAINERS_UNBOUNDED_READS").is_some())
}

/// Waits until `socket` has bytes to read or has ended, for at most `bound` (for ever without one). `false` when
/// the bound passed with nothing.
///
/// # Errors
/// `poll` failed.
pub fn wait(socket: impl AsFd, bound: Option<Duration>) -> io::Result<bool> {
    let until = bound.and_then(|bound| Instant::now().checked_add(bound));
    loop {
        let left = until.map(|until| {
            let left = until.saturating_duration_since(Instant::now());
            Timespec {
                tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(left.subsec_nanos()),
            }
        });
        match poll(&mut [PollFd::new(&socket, PollFlags::IN)], left.as_ref()) {
            Ok(0) => return Ok(false),
            Ok(_) => return Ok(true),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// A read of `socket` that an end always wakes (see the module). It keeps to the socket's read timeout, as a read does.
///
/// # Errors
/// The read's; `WouldBlock` once the timeout has passed.
pub fn read(socket: &UnixStream, out: &mut [u8]) -> io::Result<usize> {
    if !cfg!(target_os = "macos") || out.is_empty() || unguarded() {
        loop {
            match Read::read(&mut &*socket, out) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                done => return done,
            }
        }
    }
    loop {
        match recv(socket, &mut *out, RecvFlags::DONTWAIT) {
            Ok((read, _)) => return Ok(read),
            Err(Errno::INTR) => continue,
            Err(Errno::WOULDBLOCK) => {}
            Err(e) => return Err(e.into()),
        }
        if !wait(socket, socket.read_timeout().unwrap_or_default())? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
    }
}

/// Ends both ways of a connection: the peer reads an end, and whoever reads it here is woken ([`read`]), whatever has
/// ended before and whoever else holds a duplicate.
pub fn end(socket: impl AsFd) {
    let _ = shutdown(&socket, Shutdown::Write);
    let _ = shutdown(&socket, Shutdown::Read);
}

/// A Unix socket whose every read is [`read`].
#[derive(Debug)]
pub struct Waited(pub UnixStream);

impl Read for Waited {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        read(&self.0, out)
    }
}

impl Write for Waited {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.write(data)
    }

    fn write_vectored(&mut self, parts: &[io::IoSlice<'_>]) -> io::Result<usize> {
        self.0.write_vectored(parts)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
