//! A stream session on the dial port (see `guest::PortDial`), as the agent carries it: the dial-port
//! connection on one side, in frames, and on the other a socket pair whose far end is handed to the stream's
//! usual handler (a process's stream, an archive, a dialled connection, a connection to the engine's socket) as if
//! it were a stream connection of the stream port. The handler's half-close becomes the agent's end frame and the
//! engine's end frame becomes the handler's half-close, so neither end depends on Virtualization.framework
//! passing a half-close on (it now and then does not, either way).
//!
//! A handler that can take the frames itself (an archive: one thread, reads, writes and a half-close) is served
//! by [`Framed`] instead, straight on the connection: no socket pair, no relay thread, no extra copy (the pair
//! cost a 256 MiB `docker cp` 10-25 %).
//!
//! Pure over [`Wire`] and a Unix socket pair, so that it is tested on any Unix.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use doze_containers_proto::frames::{Deframer, MAX_FRAME, header};

/// The dial-port connection, as the relay uses it.
pub trait Wire: Sync {
    /// Reads what has arrived; 0 at the connection's end.
    ///
    /// # Errors
    /// The connection failed.
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;
    /// Writes all of `bytes`.
    ///
    /// # Errors
    /// The connection failed.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// Writes all of `head` then all of `payload`, in one call where it can (no copy of the payload).
    ///
    /// # Errors
    /// The connection failed.
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        let mut both = Vec::with_capacity(head.len() + payload.len());
        both.extend_from_slice(head);
        both.extend_from_slice(payload);
        self.write_all(&both)
    }
    /// Ends both directions, which wakes a thread blocked reading it.
    fn close(&self);
}

/// Writes `head` and `payload` with vectored writes until both are out.
///
/// # Errors
/// `write`'s error; a write of nothing is `WriteZero`.
pub fn write_two_with(
    head: &[u8],
    payload: &[u8],
    mut write: impl FnMut(&[io::IoSlice<'_>]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut parts = [io::IoSlice::new(head), io::IoSlice::new(payload)];
    let mut left = &mut parts[..];
    while !left.is_empty() {
        match write(left) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => io::IoSlice::advance_slices(&mut left, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Wire for UnixStream {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        Read::read(&mut &*self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        Write::write_all(&mut &*self, bytes)
    }
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        write_two_with(head, payload, |parts| {
            Write::write_vectored(&mut &*self, parts)
        })
    }
    fn close(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

/// A stream session served straight on the dial-port connection, with no socket pair and no relay thread:
/// for a handler that reads and writes from one thread and only needs a stream's reads, writes and half-close
/// (an archive, out or in). Reads give the engine's frames' payloads (read in place where they can be) and 0 at
/// its end frame; writes go as frames (header and payload in one call); [`Framed::close_write`] is the end
/// frame. [`Framed::finish`] ends the session as the relay would when the handler closes.
#[derive(Debug)]
pub struct Framed<'a, W: Wire> {
    wire: &'a W,
    reading: Mutex<Incoming>,
    /// Whether the end frame has been written.
    sent_end: AtomicBool,
    /// A read or write failed, or the engine's side ended without its end frame: the session is not whole.
    broken: AtomicBool,
}

/// What came from the engine and was not handed on yet.
#[derive(Debug)]
struct Incoming {
    /// Bytes read ahead (a header and what came with it), from `at`.
    held: Vec<u8>,
    at: usize,
    /// Payload bytes of the current frame still to come.
    left: usize,
    /// The engine's end frame has been read.
    ended: bool,
}

/// How much is read at once when a frame's header is needed.
const AHEAD: usize = 64 * 1024;

impl<'a, W: Wire> Framed<'a, W> {
    /// A session on `wire`, after its opening line; `first` is what was read past the line.
    pub fn new(wire: &'a W, first: &[u8]) -> Self {
        Self {
            wire,
            reading: Mutex::new(Incoming {
                held: first.to_vec(),
                at: 0,
                left: 0,
                ended: false,
            }),
            sent_end: AtomicBool::new(false),
            broken: AtomicBool::new(false),
        }
    }

    fn broke(&self, e: io::Error) -> io::Error {
        self.broken.store(true, Ordering::Relaxed);
        e
    }

    /// The engine's bytes; 0 at its end frame (and after).
    ///
    /// # Errors
    /// The connection failed or ended inside the frames, or a frame is too long.
    pub fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut incoming = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if incoming.ended {
                return Ok(0);
            }
            if incoming.left > 0 {
                return self.payload(&mut incoming, out);
            }
            if incoming.held.len() - incoming.at < 4 {
                self.read_ahead(&mut incoming)?;
                continue;
            }
            let from = incoming.at;
            let mut head = [0u8; 4];
            if let Some(src) = incoming.held.get(from..from + 4) {
                head.copy_from_slice(src);
            }
            incoming.at += 4;
            let len = u32::from_be_bytes(head);
            match usize::try_from(len) {
                Ok(0) => incoming.ended = true,
                Ok(len) if len <= MAX_FRAME => incoming.left = len,
                _ => {
                    return Err(self.broke(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("a frame of {len} bytes from the engine"),
                    )));
                }
            }
        }
    }

    /// Some of the current frame's payload: what was read ahead, or else read straight into `out`.
    fn payload(&self, incoming: &mut Incoming, out: &mut [u8]) -> io::Result<usize> {
        let want = incoming.left.min(out.len());
        let have = incoming.held.len() - incoming.at;
        let n = if have > 0 {
            let n = want.min(have);
            let from = incoming.at;
            if let (Some(into), Some(src)) = (out.get_mut(..n), incoming.held.get(from..from + n)) {
                into.copy_from_slice(src);
            }
            incoming.at += n;
            n
        } else {
            let into = out.get_mut(..want).unwrap_or_default();
            let n = self.wire.read(into).map_err(|e| self.broke(e))?;
            if n == 0 {
                return Err(self.broke(io::ErrorKind::UnexpectedEof.into()));
            }
            n
        };
        incoming.left -= n;
        Ok(n)
    }

    /// Reads what has arrived after what is held (a frame's header is needed).
    fn read_ahead(&self, incoming: &mut Incoming) -> io::Result<()> {
        let at = incoming.at;
        incoming.held.drain(..at);
        incoming.at = 0;
        let had = incoming.held.len();
        incoming.held.resize(had + AHEAD, 0);
        let read = self
            .wire
            .read(incoming.held.get_mut(had..).unwrap_or_default());
        incoming
            .held
            .truncate(had + read.as_ref().map_or(0, |n| *n));
        match read {
            Ok(0) => Err(self.broke(io::ErrorKind::UnexpectedEof.into())),
            Ok(_) => Ok(()),
            Err(e) => Err(self.broke(e)),
        }
    }

    /// Writes all of `bytes` as frames of at most `CHUNK` bytes.
    ///
    /// # Errors
    /// The end frame was written already, or the connection failed.
    pub fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        if self.sent_end.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        for piece in bytes.chunks(CHUNK) {
            let head = header(u32::try_from(piece.len()).unwrap_or(0));
            self.wire
                .write_two(&head, piece)
                .map_err(|e| self.broke(e))?;
        }
        Ok(())
    }

    /// The end frame, once: the engine reads the end of the stream.
    pub fn close_write(&self) {
        if !self.sent_end.swap(true, Ordering::Relaxed) && self.wire.write_all(&header(0)).is_err()
        {
            self.broken.store(true, Ordering::Relaxed);
        }
    }

    /// The handler is done: the end frame if it was not written, and the engine's frames read and dropped to
    /// its end frame. What was read past that, if the session ended whole (the connection carries the next
    /// session's line); `None` if not, and the connection is then closed.
    pub fn finish(self) -> Option<Vec<u8>> {
        self.close_write();
        let mut sink = vec![0u8; CHUNK];
        while !self.broken.load(Ordering::Relaxed) {
            match self.read(&mut sink) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let incoming = self
            .reading
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        if self.broken.load(Ordering::Relaxed) || !incoming.ended {
            self.wire.close();
            return None;
        }
        Some(
            incoming
                .held
                .get(incoming.at..)
                .unwrap_or_default()
                .to_vec(),
        )
    }
}

/// The most read at once each way, and so the longest frame sent (under `frames::MAX_FRAME`).
const CHUNK: usize = 256 * 1024;

/// Carries one stream session between `wire`, after the session's line (`first` is what was read past it), and
/// `local`, the relay's end of the pair, until both ways have ended. Gives what was read past the engine's end
/// frame if both ways ended whole (the connection then carries the next session's line); `None` if the engine's
/// side ended or failed first, in which case `wire` may be closed and `local` is shut both ways (the handler
/// reads its end and sees the other side gone, as with a stream connection that dropped).
pub fn relay<W: Wire>(wire: &W, first: &[u8], local: &UnixStream) -> Option<Vec<u8>> {
    std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .name("session-up".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let after = upward(wire, first, local);
                if after.is_none() {
                    // The engine is gone: the handler's side ends too, which ends the other direction.
                    let _ = local.shutdown(Shutdown::Both);
                }
                after
            });
        let Ok(up) = up else {
            wire.close();
            let _ = local.shutdown(Shutdown::Both);
            return None;
        };
        let whole = downward(wire, local);
        if !whole {
            // The engine's side cannot be written: it ends, which ends the other direction.
            wire.close();
            let _ = local.shutdown(Shutdown::Both);
        }
        up.join().ok().flatten().filter(|_| whole)
    })
}

/// The engine's frames to the handler, and at their end frame the handler's half-close; what came after the end
/// frame is given back. Once the handler takes no more (it closed its side), the rest of the frames are read
/// and dropped, so that the session can still end whole. `None` if the connection ended or failed first.
fn upward<W: Wire>(wire: &W, first: &[u8], local: &UnixStream) -> Option<Vec<u8>> {
    let mut frames = Deframer::new();
    let mut taking = true;
    let mut buffer = vec![0u8; CHUNK];
    // The payloads of what one read brought, written to the handler at once (a client's writes come in many
    // small frames).
    let mut payloads = Vec::with_capacity(CHUNK);
    let mut data: &[u8] = first;
    loop {
        payloads.clear();
        let used = frames
            .feed(data, |payload| {
                payloads.extend_from_slice(payload);
                Ok::<(), ()>(())
            })
            .ok()?
            .ok()?;
        if taking && !payloads.is_empty() && Write::write_all(&mut { local }, &payloads).is_err() {
            taking = false;
        }
        if frames.ended() {
            let _ = local.shutdown(Shutdown::Write);
            return Some(data.get(used..).unwrap_or_default().to_vec());
        }
        let read = wire.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        data = buffer.get(..read).unwrap_or_default();
    }
}

/// The handler's bytes to the engine as frames, and its end (or a failed read) as the end frame. Whether the end
/// frame was written.
fn downward<W: Wire>(wire: &W, local: &UnixStream) -> bool {
    // Read straight in after the frame's header, which is filled in once the length is known.
    let mut out = vec![0u8; CHUNK + 4];
    let mut reading = local;
    loop {
        let read = out
            .get_mut(4..)
            .map_or(0, |space| Read::read(&mut reading, space).unwrap_or(0));
        if let Some(head) = out.get_mut(..4) {
            head.copy_from_slice(&header(u32::try_from(read).unwrap_or(0)));
        }
        if wire
            .write_all(out.get(..4 + read).unwrap_or_default())
            .is_err()
        {
            return false;
        }
        if read == 0 {
            return true;
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
