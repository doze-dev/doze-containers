//! One process's standard streams, between its pipes (or terminal) and whichever connection is attached.
//!
//! Output is read from the process by one thread per pipe, framed ([`crate::stdcopy`], or raw for a terminal),
//! and queued; whoever queued it then drains the queue to the connection, if there is one. With no connection
//! the queue is the bounded [`Backlog`]: full before the first connection came, it holds the process back
//! ([`FIRST_COMES`]); later it lets the oldest go. Input is read from the connection by a thread started at each attach
//! and written to the process; the end of the connection's input is the end of the process's.
//!
//! A stream lives in the registry, where a new connection finds it by its ticket, from `start` until its output
//! has been delivered to its end, or its container is released.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use doze_containers_proto::{ErrorCode, Fault};

use rustix::event::{PollFd, PollFlags, poll};

use crate::backlog::Backlog;
use crate::linux::conn::Conn;
use crate::stdcopy::{CHUNK, Channel, frame};

/// The streams a connection can attach to, by ticket.
pub(crate) type Registry = Arc<Mutex<BTreeMap<String, Arc<Stream>>>>;

/// How long a process whose output nobody has come for yet is held back once the backlog is full. The engine
/// connects just after it started the process, so what is printed meanwhile must not be lost; one that does not
/// (it was killed in between) must not hold the process for ever.
const FIRST_COMES: Duration = Duration::from_millis(if cfg!(test) { 1_000 } else { 10_000 });
/// How long the last output of a killed process may take to be delivered, before its connection is cut.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// Every stream there is now.
pub(crate) fn held(registry: &Registry) -> Vec<Arc<Stream>> {
    lock(registry).values().cloned().collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct State {
    backlog: Backlog,
    /// The attached connection, for whoever ends it while another writes to it.
    attached: Option<Arc<Conn>>,
    /// Whether a connection has come, or none is waited for any more.
    met: bool,
    /// Whether the attached connection's input reached its end.
    input_done: bool,
    /// Counts attachments, so that a thread of an earlier one cannot detach a later one.
    generation: u64,
    /// Output pipes not yet at their end.
    open_outputs: usize,
    /// Where the process's input goes; `None` once closed, or for a process without input.
    stdin: Option<File>,
    /// Whether the output has been read to its end and, with a connection, delivered.
    pumped: bool,
    /// Whether the process was killed: nobody waits long for its output.
    killed: bool,
    /// Whether the process has been reaped.
    reaped: bool,
}

pub(crate) struct Stream {
    ticket: String,
    pub(crate) container: String,
    tty: bool,
    state: Mutex<State>,
    /// `met`, `pumped` or `killed` came true.
    changed: Condvar,
    /// The attached connection. Held while frames are written, so two outputs never interleave inside a frame.
    conn: Mutex<Option<Arc<Conn>>>,
    terminal: Option<OwnedFd>,
    registry: Registry,
}

/// What a new stream is made of: the agent's ends of the process's pipes or terminal.
pub(crate) struct Ends {
    pub(crate) input: Option<OwnedFd>,
    pub(crate) outputs: Vec<(Channel, OwnedFd)>,
    pub(crate) terminal: Option<OwnedFd>,
}

impl Stream {
    /// Makes the stream, puts it in the registry (replacing an ended one of the same ticket) and starts reading
    /// the process's output.
    pub(crate) fn start(
        registry: &Registry,
        ticket: &str,
        container: &str,
        tty: bool,
        ends: Ends,
    ) -> Arc<Self> {
        let state = State {
            backlog: Backlog::default(),
            attached: None,
            met: false,
            input_done: false,
            generation: 0,
            open_outputs: ends.outputs.len(),
            stdin: ends.input.map(File::from),
            pumped: false,
            killed: false,
            reaped: false,
        };
        let stream = Arc::new(Self {
            ticket: ticket.to_owned(),
            container: container.to_owned(),
            tty,
            state: Mutex::new(state),
            changed: Condvar::new(),
            conn: Mutex::new(None),
            terminal: ends.terminal,
            registry: registry.clone(),
        });
        lock(registry).insert(ticket.to_owned(), stream.clone());
        // One thread reads every output of the process, so that what it wrote to one before the other is
        // sent on in that order whenever the reader got there in between.
        let (pumping, outputs) = (stream.clone(), ends.outputs);
        std::thread::spawn(move || {
            pumping.pump(outputs);
            pumping.change(|state| state.pumped = true);
        });
        stream
    }

    fn change(&self, how: fn(&mut State)) {
        how(&mut lock(&self.state));
        self.changed.notify_all();
    }

    /// Waits until `done`, for `most` at the most.
    fn wait<'a>(
        &self,
        state: MutexGuard<'a, State>,
        most: Duration,
        done: fn(&State) -> bool,
    ) -> MutexGuard<'a, State> {
        self.changed
            .wait_timeout_while(state, most, |state| !done(state))
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    /// Reads the process's outputs to their ends, each as it has something. Standard output and standard error
    /// are two pipes, and nothing says which was written first once both hold something: then standard output
    /// is read first. (Docker has the same two pipes and two readers; the same three quick writes arrive in
    /// the order written about 5 times in 100 there.)
    fn pump(&self, outputs: Vec<(Channel, OwnedFd)>) {
        let mut open: Vec<(Channel, File)> = outputs
            .into_iter()
            .map(|(channel, fd)| (channel, File::from(fd)))
            .collect();
        let mut buffer = vec![0u8; CHUNK];
        while !open.is_empty() {
            let ready: Vec<bool> = {
                let mut fds: Vec<PollFd<'_>> = open
                    .iter()
                    .map(|(_, file)| PollFd::new(file, PollFlags::IN))
                    .collect();
                if poll(&mut fds, None).is_err() {
                    continue;
                }
                fds.iter().map(|fd| !fd.revents().is_empty()).collect()
            };
            let mut at = 0;
            for is_ready in ready {
                let Some((channel, file)) = open.get_mut(at) else {
                    break;
                };
                if !is_ready {
                    at += 1;
                    continue;
                }
                // A terminal whose far end is closed reads as an error (EIO), which is its end of file.
                match file.read(&mut buffer) {
                    Ok(0) | Err(_) => {
                        open.remove(at);
                        lock(&self.state).open_outputs -= 1;
                    }
                    Ok(read) => {
                        self.took(*channel, buffer.get(..read).unwrap_or_default());
                        at += 1;
                    }
                }
            }
        }
        self.drain();
    }

    /// Queues what was read, framed, and sends it on if a connection is attached.
    fn took(&self, channel: Channel, bytes: &[u8]) {
        let framed = if self.tty {
            bytes.to_vec()
        } else {
            frame(channel, bytes)
        };
        let attached = {
            let mut state = lock(&self.state);
            if state.backlog.is_full() && !state.met {
                state = self.wait(state, FIRST_COMES, |state| state.met);
                state.met = true;
            }
            state.backlog.push(framed, bytes.len());
            if state.met && state.attached.is_none() {
                state.backlog.shed();
            }
            state.attached.is_some()
        };
        if attached {
            self.drain();
        }
    }

    /// Writes what is queued to the attached connection, in order; and if the process's output is at its end,
    /// ends the connection and takes the stream out of the registry.
    fn drain(&self) {
        let mut conn = lock(&self.conn);
        let Some(attached) = conn.as_ref() else {
            return;
        };
        loop {
            let next = lock(&self.state).backlog.pop();
            let Some((framed, payload)) = next else { break };
            if attached.write_all(&framed).is_err() {
                // The connection broke: what was being written waits for the next one.
                let mut state = lock(&self.state);
                state.backlog.put_back(framed, payload);
                state.attached = None;
                *conn = None;
                return;
            }
        }
        let mut state = lock(&self.state);
        if state.open_outputs == 0 && state.backlog.is_empty() {
            attached.close();
            state.attached = None;
            *conn = None;
            drop(state);
            let mut registry = lock(&self.registry);
            if registry
                .get(&self.ticket)
                .is_some_and(|held| std::ptr::eq(Arc::as_ptr(held), self))
            {
                registry.remove(&self.ticket);
            }
        }
    }

    /// Attaches a connection: `greeting` (the agent's hello line) is written first, then everything queued, then
    /// output as it comes. One connection at a time; a second is refused unless the first is gone.
    pub(crate) fn attach(self: &Arc<Self>, conn: Conn, greeting: &[u8]) -> Result<(), Fault> {
        let mut slot = lock(&self.conn);
        if let Some(old) = slot.as_ref() {
            if !(lock(&self.state).input_done && old.hung_up()) {
                return Err(Fault::new(
                    ErrorCode::Conflict,
                    "the stream ticket is in use",
                ));
            }
            old.close();
        }
        let failed = |e| Fault::new(ErrorCode::Host, format!("attaching the stream: {e}"));
        let reader = conn.try_clone().map_err(failed)?;
        conn.write_all(greeting).map_err(failed)?;
        let conn = Arc::new(conn);
        *slot = Some(conn.clone());
        let (stdin, generation) = {
            let mut state = lock(&self.state);
            state.attached = Some(conn);
            state.met = true;
            state.input_done = false;
            state.generation += 1;
            (
                state.stdin.as_ref().and_then(|file| file.try_clone().ok()),
                state.generation,
            )
        };
        self.changed.notify_all();
        drop(slot);
        let stream = self.clone();
        std::thread::spawn(move || stream.input(&reader, stdin, generation));
        self.drain();
        Ok(())
    }

    /// Copies a connection's input to the process until the connection's input ends, which (without a terminal)
    /// is the end of the process's standard input.
    fn input(&self, from: &Conn, mut stdin: Option<File>, generation: u64) {
        let mut buffer = vec![0u8; CHUNK];
        loop {
            let read = match from.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            if let Some(file) = stdin.as_mut()
                && file
                    .write_all(buffer.get(..read).unwrap_or_default())
                    .is_err()
            {
                stdin = None;
            }
        }
        // The end of input is either the engine's half-close (output goes on to it) or the engine gone
        // altogether; if gone, detach now, so that what the process prints next is kept and not written into
        // a dead connection.
        let mut slot = lock(&self.conn);
        let mut state = lock(&self.state);
        if state.generation != generation {
            return;
        }
        state.input_done = true;
        if !self.tty {
            // Our copy goes when `stdin` drops; this lets go of the stream's own, and the pipe closes.
            state.stdin = None;
        }
        if from.hung_up() {
            state.attached = None;
            *slot = None;
        }
    }

    /// Sets the terminal's size.
    pub(crate) fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        let Some(terminal) = &self.terminal else {
            return Err(std::io::Error::other("the process has no terminal"));
        };
        let size = rustix::termios::Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        Ok(rustix::termios::tcsetwinsize(terminal.as_fd(), size)?)
    }

    /// Bytes held for a connection, and bytes thrown away.
    pub(crate) fn held(&self) -> (u64, u64) {
        let state = lock(&self.state);
        (state.backlog.bytes(), state.backlog.dropped())
    }

    /// The process has been reaped: its standard input is let go of.
    pub(crate) fn reaped(&self) {
        let mut state = lock(&self.state);
        state.reaped = true;
        state.stdin = None;
    }

    /// The process was killed, or its container is going: see [`Stream::deliver`].
    pub(crate) fn killed(&self) {
        self.change(|state| (state.killed, state.met) = (true, true));
    }

    /// Waits until the output of the process, which has been reaped, is delivered to its end: its exit is reported
    /// after that. For as long as the reader takes, if the process ended by itself. Once it is killed, for [`LAST_WORDS`];
    /// then the stream is ended, or a client that does not read would keep its container from ever stopping.
    pub(crate) fn deliver(&self) {
        let state = lock(&self.state);
        let state = self.wait(state, Duration::MAX, |s| s.pumped || s.killed);
        let state = self.wait(state, LAST_WORDS, |s| s.pumped);
        let late = !state.pumped;
        drop(state);
        if late {
            self.forget();
        }
    }

    pub(crate) fn is_reaped(&self) -> bool {
        lock(&self.state).reaped
    }

    /// Lets go of the attached connection, if any: what the process prints from now on is kept for the next
    /// one. (The engine's control connection closed, and with the engine go all its connections; over vsock the
    /// agent would otherwise learn of a dead stream connection only by losing the first thing written to it.)
    pub(crate) fn detach(&self) {
        // Closed first: a thread that writes to it has it locked, and may wait for a reader that is gone.
        let attached = {
            let mut state = lock(&self.state);
            state.met = true;
            state.attached.take()
        };
        self.changed.notify_all();
        if let Some(conn) = attached {
            conn.close();
            let mut slot = lock(&self.conn);
            if slot.as_ref().is_some_and(|held| Arc::ptr_eq(held, &conn)) {
                *slot = None;
            }
        }
    }

    /// Takes the stream out of the registry and ends its connection, if any: its container is released, or its
    /// process never started.
    pub(crate) fn forget(&self) {
        let mut registry = lock(&self.registry);
        if registry
            .get(&self.ticket)
            .is_some_and(|held| std::ptr::eq(Arc::as_ptr(held), self))
        {
            registry.remove(&self.ticket);
        }
        drop(registry);
        self.detach();
    }
}

#[cfg(test)]
mod tests;
