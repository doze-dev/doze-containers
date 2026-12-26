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
//!
//! The frames are `doze-session`'s, and so is the window: the agent sends no more of a stream than this side has said it
//! took. Without it a client that did not read (`docker run app | less`) stopped every connection of the VM.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_session::{FIRST, WINDOW, Windows};

use crate::agent::Duplex;
use crate::handover::Handed;

/// How long the end of a session that ended whole may take on the connection (a word each way) before it is closed
/// instead of used again.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// How long a stream may get before it is given the whole window.
const SHORT: usize = FIRST as usize / 4;

struct Inner {
    /// Shared with the thread that reads ahead, which ends with the agent's end or when this cuts the session.
    frames: Arc<doze_session::Framed<Arc<UnixStream>>>,
    /// Bytes read so far, until the window is widened.
    taken: AtomicUsize,
    /// Whether the reader starts that thread itself, before it waits for something else ([`Framed::read_ahead`]).
    by_reader: bool,
    ahead: AtomicBool,
    /// Where the connection goes when this is done with: back to the pool, or closed.
    session: Mutex<Option<Handed>>,
}

impl Inner {
    /// The agent's bytes, and a word to it about the room this makes. That word may have to wait: another thread is writing,
    /// or the socket is full; and what both wait for may be a read of this very connection. So before this waits, somebody
    /// else reads.
    fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.frames.read_untold(out)?;
        self.took(n);
        if self.by_reader
            && !self.ahead.load(Ordering::Relaxed)
            && !self.frames.tell_at_once(|socket| takes_a_word(socket))
            && !self.read_ahead()
        {
            self.frames.cut();
            return Err(io::Error::other("no thread to read a session ahead"));
        }
        self.frames.tell();
        Ok(n)
    }

    /// A stream longer than a few lines is read ahead from here on, by a thread of its own: the framework's socket holds
    /// 8 KiB, and while it is full the whole VM waits (`doze_session`). The agent sends no more than the window, so that is
    /// the most held here for a client that does not read.
    fn took(&self, n: usize) {
        let before = self.taken.fetch_add(n, Ordering::Relaxed);
        if before > SHORT || before + n <= SHORT {
            return;
        }
        // Without a thread the stream goes on in the small window: slower, and as safe.
        if self.by_reader || self.read_ahead() {
            self.frames.widen(WINDOW);
        }
    }

    /// Whether the stream is read ahead from here on, by a thread of its own.
    fn read_ahead(&self) -> bool {
        if self.ahead.swap(true, Ordering::Relaxed) {
            return true;
        }
        let frames = Arc::clone(&self.frames);
        std::thread::Builder::new()
            .name("read-ahead".into())
            .stack_size(128 * 1024)
            .spawn(move || frames.read_ahead())
            .is_ok()
    }

    /// Whether the session ended whole and its connection is clean. A peer that reads or says nothing more must not hold
    /// this: each word waits at most [`LAST_WORDS`].
    fn whole(&self) -> bool {
        let (frames, socket) = (&self.frames, self.frames.wire());
        let clean = || frames.finish().is_some_and(|rest| rest.is_empty());
        if !frames.broken() && frames.settled() {
            return clean();
        }
        if frames.broken() || socket.set_write_timeout(Some(LAST_WORDS)).is_err() {
            return false;
        }
        if !frames.far_ended() {
            frames.close_write();
            return false;
        }
        socket.set_read_timeout(Some(LAST_WORDS)).is_ok()
            && clean()
            && socket.set_read_timeout(None).is_ok()
            && socket.set_write_timeout(None).is_ok()
    }
}

/// Whether a write of a few bytes would not wait now.
fn takes_a_word(socket: &UnixStream) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut asked = [PollFd::new(socket, PollFlags::OUT)];
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    poll(&mut asked, Some(&now)).is_ok_and(|n| n > 0)
}

impl Drop for Inner {
    fn drop(&mut self) {
        let whole = self.whole();
        if !whole {
            self.frames.cut();
        }
        let session = self
            .session
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = session.take()
            && whole
        {
            session.give_back();
        }
        // Otherwise closed here, and the helper told (`Handed`'s drop).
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
            .field("far_ended", &self.inner.frames.far_ended())
            .finish_non_exhaustive()
    }
}

impl Framed {
    /// A session on `session`'s connection, its opening line already written; `windows` is what the line asked for.
    #[must_use]
    pub fn new(session: Handed, windows: Option<Windows>) -> Self {
        Self::over(session.shared(), Some(session), windows)
    }

    /// A published port's session, its line written with `sent` bytes of the client's as the first frame. The agent's answer
    /// must be read first ([`Framed::answer`]). Its reader calls [`Framed::read_ahead`] before it waits for anything but this, if
    /// [`Framed::must_be_read`].
    #[must_use]
    pub fn port(session: Handed, windows: Option<Windows>, sent: usize) -> Self {
        let socket = session.shared();
        let frames = doze_session::Framed::new(socket, &[], windows.map(Windows::at_the_engine));
        Self::of(
            frames.having_sent(sent).awaiting_answer(),
            Some(session),
            true,
        )
    }

    /// Whether the agent may have sent more than the connection holds unread.
    #[must_use]
    pub fn must_be_read(&self) -> bool {
        self.inner.taken.load(Ordering::Relaxed) > SHORT
    }

    /// The reader is about to wait for something else: the stream is read ahead from here on. `false` if it cannot be, and
    /// the session must then be cut rather than left unread.
    #[must_use]
    pub fn read_ahead(&self) -> bool {
        self.inner.read_ahead()
    }

    /// The agent's answer, as [`doze_session::Framed::answer`].
    ///
    /// # Errors
    /// The connection failed or ended first.
    pub fn answer(&self, ok: u8) -> io::Result<Option<Vec<u8>>> {
        self.inner.frames.answer(ok)
    }

    /// As [`doze_session::Framed::room`].
    #[must_use]
    pub fn room(&self, look: Duration, still: &dyn Fn() -> bool) -> Option<usize> {
        self.inner.frames.room(look, still)
    }

    /// Cuts the session short: whoever reads or writes it is woken, and the connection is closed.
    pub fn cut(&self) {
        self.inner.frames.cut();
    }

    fn of(
        frames: doze_session::Framed<Arc<UnixStream>>,
        session: Option<Handed>,
        by_reader: bool,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                frames: Arc::new(frames),
                taken: AtomicUsize::new(0),
                by_reader,
                ahead: AtomicBool::new(false),
                session: Mutex::new(session),
            }),
        }
    }

    /// A session on a plain socket (tests, and the fake agent): nothing to give back.
    #[must_use]
    pub fn over(
        socket: Arc<UnixStream>,
        session: Option<Handed>,
        windows: Option<Windows>,
    ) -> Self {
        let room = windows.map(Windows::at_the_engine);
        Self::of(doze_session::Framed::new(socket, &[], room), session, false)
    }
}

impl Read for Framed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.inner.read(out)
    }
}

impl Write for Framed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.inner.frames.write_all(bytes).map(|()| bytes.len())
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
        self.inner.frames.close_write();
    }

    /// After the agent's end: the end frame, and the connection is used again. Before it: the session cut short,
    /// the connection shut both ways (a thread blocked reading or writing it wakes) and not used again.
    fn close(&self) {
        if self.inner.frames.far_ended() {
            self.inner.frames.close_write();
        } else {
            self.inner.frames.cut();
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
