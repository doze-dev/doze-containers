//! An [`Endpoint`] over a byte stream, with the caller's threads: one reads ([`Reader::event`]), one writes
//! ([`Handle::run_writer`]), and any thread sends through the [`Handle`]. Nobody holds the connection's lock
//! while it reads or writes the stream, and a sender never waits for the peer's window: what it sends is
//! queued and the writer puts it out as windows open.

use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::endpoint::{Config, Endpoint, Event, Refused, Role, Sent};
use crate::error::Reason;
use crate::hpack::Field;

/// Bytes the writer gathers before it writes.
const WRITE_BUDGET: usize = 256 * 1024;
const READ_BUFFER: usize = 64 * 1024;

#[derive(Debug)]
struct State {
    endpoint: Endpoint,
    /// Nothing more will be queued: the writer writes what is left and ends.
    closed: bool,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    work: Condvar,
}

/// The sending side of a connection; clones share it.
#[derive(Debug, Clone)]
pub struct Handle(Arc<Shared>);

/// Why a connection's reader stopped.
#[derive(Debug)]
pub enum Stop {
    /// The peer broke a rule of HTTP/2; it is sent a GOAWAY.
    Protocol(crate::Error),
    Io(io::Error),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Protocol(e) => e.fmt(f),
            Stop::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Stop {}

/// The reading side of a connection.
#[derive(Debug)]
pub struct Reader<R> {
    from: R,
    handle: Handle,
    buf: Vec<u8>,
}

/// A connection over `from`: its handle, and the reader for the caller's reading thread. Nothing is written
/// until some thread runs [`Handle::run_writer`].
pub fn connection<R: Read>(role: Role, config: Config, from: R) -> (Handle, Reader<R>) {
    let state = State {
        endpoint: Endpoint::new(role, config),
        closed: false,
    };
    let handle = Handle(Arc::new(Shared {
        state: Mutex::new(state),
        work: Condvar::new(),
    }));
    let reader = Reader {
        from,
        handle: handle.clone(),
        buf: vec![0; READ_BUFFER],
    };
    (handle, reader)
}

impl<R: Read> Reader<R> {
    /// The next event, waiting for the peer; `None` when the peer closed the stream of bytes.
    ///
    /// # Errors
    /// The read failed, or the peer broke a rule of the connection.
    pub fn event(&mut self) -> Result<Option<Event>, Stop> {
        loop {
            if let Some(event) = self.handle.lock().endpoint.event() {
                return Ok(Some(event));
            }
            let n = match self.from.read(&mut self.buf) {
                Ok(0) => return Ok(None),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(Stop::Io(e)),
            };
            let result = self
                .handle
                .lock()
                .endpoint
                .receive(self.buf.get(..n).unwrap_or_default());
            // Acknowledgements and window updates may wait, and windows may have opened.
            self.handle.0.work.notify_all();
            result.map_err(Stop::Protocol)?;
        }
    }
}

impl Handle {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with<T>(&self, f: impl FnOnce(&mut Endpoint) -> T) -> T {
        let result = f(&mut self.lock().endpoint);
        self.0.work.notify_all();
        result
    }

    /// See [`Endpoint::open`].
    ///
    /// # Errors
    /// [`Refused`], as there.
    pub fn open(&self, fields: &[Field], end_stream: bool) -> Result<u32, Refused> {
        self.with(|e| e.open(fields, end_stream))
    }

    /// See [`Endpoint::send_headers`].
    pub fn send_headers(&self, stream: u32, fields: &[Field], end_stream: bool) -> bool {
        self.with(|e| e.send_headers(stream, fields, end_stream))
    }

    /// See [`Endpoint::send_data`]. Never waits: the bytes are queued.
    pub fn send_data(&self, stream: u32, data: Vec<u8>, end_stream: bool) -> bool {
        self.with(|e| e.send_data(stream, data, end_stream))
    }

    /// See [`Endpoint::reset`].
    pub fn reset(&self, stream: u32, reason: Reason) {
        self.with(|e| e.reset(stream, reason));
    }

    /// See [`Endpoint::release`].
    pub fn release(&self, stream: u32, bytes: usize) {
        self.with(|e| e.release(stream, bytes));
    }

    /// See [`Endpoint::go_away`].
    pub fn go_away(&self, reason: Reason) {
        self.with(|e| e.go_away(reason));
    }

    /// Nothing more will be sent: the writer writes what is queued and can be written, then returns.
    pub fn close(&self) {
        self.lock().closed = true;
        self.0.work.notify_all();
    }

    /// Writes the connection to `to` until [`Handle::close`], or until the connection failed and its GOAWAY
    /// is written. `sent` is told of each stream's DATA after it is written (never under the lock).
    ///
    /// # Errors
    /// A write failed. The connection is closed then.
    pub fn run_writer<W: Write>(&self, mut to: W, mut sent: impl FnMut(Sent)) -> io::Result<()> {
        let (mut out, mut notes) = (Vec::new(), Vec::new());
        loop {
            {
                let mut state = self.lock();
                loop {
                    state.endpoint.write(&mut out, WRITE_BUDGET, &mut notes);
                    if !out.is_empty() {
                        break;
                    }
                    if state.closed || state.endpoint.failed().is_some() {
                        return to.flush();
                    }
                    state = self
                        .0
                        .work
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            if let Err(e) = to.write_all(&out).and_then(|()| to.flush()) {
                self.close();
                return Err(e);
            }
            out.clear();
            notes.drain(..).for_each(&mut sent);
        }
    }
}
