//! A process's stream as a session on the agent's dial port (see `guest::PortDial`): the connection is one
//! the helper handed over (no copy of the helper's on the bytes' path), and every byte after the hello line is
//! in frames, each direction ended by its empty frame and not by a half-close. Virtualization.framework now and
//! then loses a half-close on a vsock connection, either way: through the helper's bridge the end of a
//! `docker run -i` client's input then never reached the process (`cat` ran on, 1 in about 2,500), as the end
//! of a published port's reply did not reach its client.
//!
//! The connection is kept until both directions have ended; then it goes back to the dial port's pool for the
//! next session (connection or stream). One cut short (a client gone, a read that failed) is closed, and only
//! then is the helper told it may close its own object of it.

use std::io::{self, BufReader, IoSlice, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use doze_containers_proto::frames::{MAX_FRAME, header};

use crate::agent::Duplex;
use crate::handover::Handed;

/// The most sent in one frame: what a client writes at once is cut into frames of at most this.
const MOST: usize = 256 * 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Reading {
    from: BufReader<UnixStream>,
    /// Bytes of the current frame still to come.
    left: usize,
}

struct Inner {
    socket: UnixStream,
    reading: Mutex<Reading>,
    /// Held while a frame is written; whether the end frame has been.
    sent_end: Mutex<bool>,
    /// The agent's end frame has been read.
    far_ended: AtomicBool,
    /// The session was cut short: the connection is not used again.
    broken: AtomicBool,
    /// Where the connection goes when this is done with: back to the pool, or closed.
    session: Mutex<Option<Handed>>,
}

impl Inner {
    /// Sends the end frame, once.
    fn end(&self) {
        let mut sent = lock(&self.sent_end);
        if !*sent {
            *sent = true;
            if (&self.socket).write_all(&header(0)).is_err() {
                self.broken.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if !self.broken.load(Ordering::Relaxed) {
            // A peer that reads nothing more must not hold this: the end frame waits at most a second.
            let _ = self.socket.set_write_timeout(Some(Duration::from_secs(1)));
            self.end();
        }
        let whole = *lock(&self.sent_end)
            && self.far_ended.load(Ordering::Relaxed)
            && !self.broken.load(Ordering::Relaxed);
        if let Some(session) = lock(&self.session).take() {
            if whole && self.socket.set_write_timeout(None).is_ok() {
                session.give_back();
            } else {
                // Closed here, and the helper told (`Handed`'s drop).
                drop(session);
            }
        }
    }
}

/// See the module documentation. Each [`Duplex::split`] is another handle on the same session; the connection
/// is done with when the last is dropped.
pub struct Framed {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Framed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Framed")
            .field("far_ended", &self.inner.far_ended.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Framed {
    /// A session on `session`'s connection, its opening line already written.
    ///
    /// # Errors
    /// The socket cannot be duplicated.
    pub fn new(session: Handed) -> io::Result<Self> {
        let socket = session.stream().try_clone()?;
        Self::over(socket, Some(session))
    }

    /// A session on a plain socket (tests, and the fake agent): nothing to give back.
    ///
    /// # Errors
    /// The socket cannot be duplicated.
    pub fn over(socket: UnixStream, session: Option<Handed>) -> io::Result<Self> {
        let reading = Reading {
            from: BufReader::with_capacity(64 * 1024, socket.try_clone()?),
            left: 0,
        };
        Ok(Self {
            inner: Arc::new(Inner {
                socket,
                reading: Mutex::new(reading),
                sent_end: Mutex::new(false),
                far_ended: AtomicBool::new(false),
                broken: AtomicBool::new(false),
                session: Mutex::new(session),
            }),
        })
    }

    fn broke(&self, e: io::Error) -> io::Error {
        self.inner.broken.store(true, Ordering::Relaxed);
        e
    }
}

impl Read for Framed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut reading = lock(&self.inner.reading);
        loop {
            if self.inner.far_ended.load(Ordering::Relaxed) {
                return Ok(0);
            }
            if reading.left > 0 {
                let want = reading.left.min(out.len());
                let Some(into) = out.get_mut(..want) else {
                    return Ok(0);
                };
                let n = reading.from.read(into).map_err(|e| self.broke(e))?;
                if n == 0 {
                    return Err(self.broke(io::ErrorKind::UnexpectedEof.into()));
                }
                reading.left -= n;
                return Ok(n);
            }
            let mut head = [0u8; 4];
            reading
                .from
                .read_exact(&mut head)
                .map_err(|e| self.broke(e))?;
            let len = u32::from_be_bytes(head);
            if len == 0 {
                self.inner.far_ended.store(true, Ordering::Relaxed);
                return Ok(0);
            }
            if usize::try_from(len).map_or(true, |len| len > MAX_FRAME) {
                return Err(self.broke(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("a frame of {len} bytes from the agent"),
                )));
            }
            reading.left = usize::try_from(len).unwrap_or(0);
        }
    }
}

impl Write for Framed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(payload) = bytes.get(..bytes.len().min(MOST)) else {
            return Ok(0);
        };
        if payload.is_empty() {
            return Ok(0);
        }
        let head = header(u32::try_from(payload.len()).unwrap_or(0));
        let sent = lock(&self.inner.sent_end);
        if *sent {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        // The header and the payload in one call, with no copy of the payload.
        let mut parts = [IoSlice::new(&head), IoSlice::new(payload)];
        let mut left = &mut parts[..];
        while !left.is_empty() {
            match (&self.inner.socket).write_vectored(left) {
                Ok(0) => return Err(self.broke(io::ErrorKind::WriteZero.into())),
                Ok(n) => IoSlice::advance_slices(&mut left, n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(self.broke(e)),
            }
        }
        drop(sent);
        Ok(payload.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Duplex for Framed {
    fn split(&self) -> io::Result<Box<dyn Duplex>> {
        Ok(Box::new(Self {
            inner: Arc::clone(&self.inner),
        }))
    }

    /// The end frame: the process reads the end of its input.
    fn close_write(&self) {
        self.inner.end();
    }

    /// After the agent's end: the end frame, and the connection is used again. Before it: the session cut short,
    /// the connection shut both ways (a thread blocked reading or writing it wakes) and not used again.
    fn close(&self) {
        if self.inner.far_ended.load(Ordering::Relaxed) {
            self.inner.end();
        } else {
            self.inner.broken.store(true, Ordering::Relaxed);
            let _ = self.inner.socket.shutdown(Shutdown::Both);
        }
    }

    /// A Unix socket whose bytes are the session's: one end of a pair, the other carried to and from the frames
    /// by two threads, each until its direction ends.
    fn unix(&self) -> Option<UnixStream> {
        let (ours, theirs) = UnixStream::pair().ok()?;
        let (mut from_guest, mut to_guest) = (self.split().ok()?, self.split().ok()?);
        // The far end's user may end its side with a half-close: the read of it waits in `poll` (`readable`).
        let (mut down, mut up) = (ours.try_clone().ok()?, crate::readable::Waited(ours));
        std::thread::Builder::new()
            .name("framed-down".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let _ = io::copy(&mut from_guest, &mut down);
                let _ = down.shutdown(Shutdown::Write);
            })
            .ok()?;
        std::thread::Builder::new()
            .name("framed-up".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let _ = io::copy(&mut up, &mut to_guest);
                to_guest.close_write();
            })
            .ok()?;
        Some(theirs)
    }
}

#[cfg(test)]
mod tests;
