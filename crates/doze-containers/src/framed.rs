//! A process's stream as a session on the agent's dial port (`guest::STREAM_SESSIONS`): the connection is one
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
        let (mut down, mut up) = (ours.try_clone().ok()?, ours);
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
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)] // WHY: tests

    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use doze_containers_proto::frames::{Deframer, push_frame};

    use super::Framed;
    use crate::agent::Duplex;

    /// A socket pair whose reads and writes give up after 10 s: a test fails, it does not hang.
    fn pair() -> (UnixStream, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        for end in [&a, &b] {
            end.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            end.set_write_timeout(Some(Duration::from_secs(10)))
                .unwrap();
        }
        (a, b)
    }

    fn deframe(guest: &mut UnixStream) -> Vec<u8> {
        let mut deframer = Deframer::new();
        let mut got = Vec::new();
        let mut chunk = [0u8; 4096];
        while !deframer.ended() {
            let n = guest.read(&mut chunk).unwrap();
            assert!(n > 0, "ended before the end frame");
            deframer
                .feed(&chunk[..n], |p| {
                    got.extend_from_slice(p);
                    Ok::<(), ()>(())
                })
                .unwrap()
                .unwrap();
        }
        got
    }

    #[test]
    fn bytes_go_as_frames_and_each_end_is_its_empty_frame_with_the_connection_left_open() {
        let (ours, mut guest) = pair();
        let mut stream = Framed::over(ours, None).unwrap();
        let mut down = Vec::new();
        push_frame(&mut down, b"hel");
        push_frame(&mut down, b"lo\n");
        push_frame(&mut down, b"");
        guest.write_all(&down).unwrap();
        // Read a byte at a time across frames, then the end; and again the end.
        let mut got = Vec::new();
        let mut byte = [0u8; 1];
        while stream.read(&mut byte).unwrap() == 1 {
            got.push(byte[0]);
        }
        assert_eq!(got, b"hello\n");
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
        stream.write_all(b"input").unwrap();
        stream.close_write();
        assert!(stream.write_all(b"late").is_err(), "nothing after the end");
        assert_eq!(deframe(&mut guest), b"input");
        // Closed after both ends: the session ended whole, nothing is shut or sent after the end frame (and
        // with no connection of the helper's to give back to, the last handle closes it).
        stream.close();
        drop(stream);
        let mut rest = Vec::new();
        guest.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "{rest:?}");
    }

    #[test]
    fn closed_before_the_agents_end_the_session_is_cut_and_a_blocked_reader_wakes() {
        // No read timeout on the engine's end: the reader must be woken by the close (`joined` bounds it).
        let (ours, mut guest) = UnixStream::pair().unwrap();
        guest
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let stream = Framed::over(ours, None).unwrap();
        let mut reader = stream.split().unwrap();
        let blocked = std::thread::spawn(move || reader.read(&mut [0u8; 16]));
        std::thread::sleep(Duration::from_millis(50));
        stream.close();
        let read = crate::testkit::joined(blocked, "the blocked reader wakes");
        assert!(!matches!(read, Ok(n) if n > 0));
        // The agent reads the connection's end (no end frame: the session was cut short).
        let mut rest = Vec::new();
        guest.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
    }

    #[test]
    fn a_large_write_is_cut_into_frames_and_a_connection_cut_inside_a_frame_is_an_error() {
        let (ours, mut guest) = pair();
        let mut stream = Framed::over(ours, None).unwrap();
        let big = vec![9u8; 600 * 1024];
        let writer = {
            let mut w = stream.split().unwrap();
            let big = big.clone();
            std::thread::spawn(move || {
                w.write_all(&big).unwrap();
                w.close_write();
            })
        };
        assert_eq!(deframe(&mut guest), big);
        crate::testkit::joined(writer, "the large write");
        guest.write_all(&[0, 0, 0, 10, 1, 2]).unwrap();
        drop(guest);
        let mut got = [0u8; 16];
        assert_eq!(stream.read(&mut got).unwrap(), 2);
        assert!(stream.read(&mut got).is_err());
    }

    #[test]
    fn as_a_unix_socket_the_session_is_carried_both_ways() {
        let (ours, mut guest) = pair();
        let stream = Framed::over(ours, None).unwrap();
        let mut socket = stream.unix().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        drop(stream);
        let mut down = Vec::new();
        push_frame(&mut down, b"GET / HTTP/1.0\r\n\r\n");
        push_frame(&mut down, b"");
        guest.write_all(&down).unwrap();
        let mut request = Vec::new();
        socket.read_to_end(&mut request).unwrap();
        assert_eq!(request, b"GET / HTTP/1.0\r\n\r\n");
        socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
        socket.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(deframe(&mut guest), b"HTTP/1.0 200 OK\r\n\r\n");
    }

    /// A guest's end of a dial-port connection: session after session, each opened by a line, its stream an echo
    /// of the input after a greeting, carried by the agent's own relay. Counts its sessions.
    fn guest(end: UnixStream, sessions: std::sync::mpsc::Sender<()>) {
        let mut held = Vec::new();
        loop {
            while !held.contains(&b'\n') {
                let mut chunk = [0u8; 256];
                match (&end).read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => held.extend_from_slice(&chunk[..n]),
                }
            }
            let at = held.iter().position(|b| *b == b'\n').unwrap();
            let rest = held.split_off(at + 1);
            let (local, handler) = UnixStream::pair().unwrap();
            std::thread::spawn(move || {
                let mut handler = handler;
                handler
                    .write_all(b"{\"proto\":1,\"peer\":\"agent\"}\n")
                    .unwrap();
                let mut input = Vec::new();
                handler.read_to_end(&mut input).unwrap();
                handler.write_all(&input).unwrap();
            });
            match doze_guest::session::relay(&end, &rest, &local) {
                Some(after) => held = after,
                None => return,
            }
            let _ = sessions.send(());
        }
    }

    /// Five sessions one after another, each on a connection the pool hands out, served by a guest on every
    /// connection the helper makes; the helper hands over its top-ups `late`, and the next session is taken
    /// `between` after the last ended.
    fn sessions_end_whole(name: &str, late: Duration, between: Duration) {
        let dir = std::env::temp_dir().join(format!("dzc-framed-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crate::handover::fake::Helper {
            path,
            guest: ends,
            released,
        } = crate::handover::fake::helper_late(&dir, true, late);
        let handover = crate::handover::Handover::open(&path, 10_242).unwrap();
        let (done, sessions) = std::sync::mpsc::channel();
        // A guest on every connection the helper makes, the pool's top-ups too: the pool hands out the last
        // connection that became idle, which is a top-up if one landed after the last session gave its own back.
        // (Guests on only the first `LOW` left such a session unanswered, and the test waited for ever.)
        std::thread::spawn(move || {
            while let Ok(end) = ends.recv_timeout(Duration::from_secs(30)) {
                let done = done.clone();
                std::thread::spawn(move || guest(end, done));
            }
        });
        for n in 0..5 {
            let session = handover.take(Duration::from_secs(5)).unwrap();
            // Bounded: a connection no guest serves fails the test here instead of hanging it.
            session
                .stream()
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            session.stream().write_all(b"{\"stream\":\"x\"}\n").unwrap();
            let mut stream = Framed::new(session).unwrap();
            let mut greeting = [0u8; 27];
            stream.read_exact(&mut greeting).unwrap_or_else(|e| {
                panic!("session {n}: no greeting within 5 s ({e}): no guest serves its connection")
            });
            stream.write_all(format!("input {n}").as_bytes()).unwrap();
            stream.close_write();
            let mut back = Vec::new();
            stream.read_to_end(&mut back).unwrap();
            assert_eq!(back, format!("input {n}").as_bytes());
            drop(stream);
            sessions.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(between);
        }
        // Every session ended whole: no connection was closed, so the helper was told of none.
        assert!(released.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_that_ended_whole_gives_its_connection_back_for_the_next() {
        sessions_end_whole("now", Duration::ZERO, Duration::ZERO);
    }

    /// The interleaving that hung the test suite (over an hour at 0% CPU, under load): the pool's top-up
    /// came after a session had given its connection back, so the next session was handed a newer connection.
    #[test]
    fn a_session_on_a_connection_made_after_the_last_was_given_back_is_served() {
        // Top-ups land 30, 60, .. ms after the first take; the sessions are 50 ms apart: each top-up lands after
        // a session gave its connection back, and the next session takes the newest.
        sessions_end_whole("late", Duration::from_millis(30), Duration::from_millis(50));
    }
}
