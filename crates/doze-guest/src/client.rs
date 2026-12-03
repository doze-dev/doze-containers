//! The engine's side, small and blocking: what the tests and the VM harness drive the agent with.
//!
//! A [`Client`] holds one control connection and opens one stream connection per process it attaches to. It
//! sends requests and waits for their answers, and meanwhile keeps everything else the agent says: each
//! process's output by ticket, each exit, each pressure event. Both kinds of connection are Unix sockets here:
//! the agent's own on a Linux host, and on macOS the ones the VM harness puts in front of the guest's vsock
//! ports. The engine proper will have its own client; this one is for tests.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Capabilities, Event, Frame, Op, Request};
use doze_containers_proto::wire::{self, Decoder};
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket};

use crate::stdcopy::Channel;

/// How a process ended, as the agent reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    /// The exit code (128 plus the signal for a kill).
    pub code: i32,
    /// Whether the kernel killed it for memory.
    pub oom: bool,
    /// Bytes of its output the agent threw away because nobody was connected.
    pub dropped_bytes: u64,
}

/// What one process has printed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// Standard output (and, for a process with a terminal, everything).
    pub stdout: Vec<u8>,
    /// Standard error.
    pub stderr: Vec<u8>,
    /// Both, in the order their frames arrived.
    pub merged: Vec<u8>,
    /// How many bytes of output arrived, kept or not.
    pub received: u64,
    /// Whether the stream connection reached its end.
    pub ended: bool,
    /// When its first byte arrived.
    pub first_byte: Option<Instant>,
}

/// How to attach to a process's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attach {
    /// The process has a terminal: the connection is raw bytes, not framed.
    pub tty: bool,
    /// Keep the output (the default). Without it only [`Output::received`] counts, for streams too big to hold.
    pub keep: bool,
}

impl Attach {
    /// For a process with or without a terminal, keeping its output.
    #[must_use]
    pub fn new(tty: bool) -> Self {
        Self { tty, keep: true }
    }
}

enum Incoming {
    Control(io::Result<Vec<u8>>),
    Output {
        ticket: String,
        channel: Channel,
        bytes: Vec<u8>,
        count: u64,
    },
    End {
        ticket: String,
    },
}

/// The engine's end of one agent.
pub struct Client {
    control: UnixStream,
    streams: PathBuf,
    incoming: Receiver<Incoming>,
    sender: Sender<Incoming>,
    decoder: Decoder,
    next_id: u64,
    writers: BTreeMap<String, UnixStream>,
    /// How long any one wait may last.
    pub patience: Duration,
    /// The agent's hello, once seen.
    pub hello: Option<Hello>,
    /// The agent's capabilities, once it is ready.
    pub ready: Option<Capabilities>,
    /// What the agent said it lacks, if it answered `not-ready`: the missing features and the fault.
    pub not_ready: Option<(Vec<String>, Fault)>,
    /// When the `ready` frame arrived.
    pub ready_at: Option<Instant>,
    answers: BTreeMap<u64, Result<Answer, Fault>>,
    /// Output by ticket, for the streams attached to.
    pub output: BTreeMap<String, Output>,
    /// Exits by ticket.
    pub exits: BTreeMap<String, Exit>,
    /// The order answers and exits arrived in, as `answer <id>` and `exited <ticket>`: an engine relies on a
    /// process's `started` coming before its `exited`. Kept to the last 10,000.
    pub arrivals: std::collections::VecDeque<String>,
    /// The levels of the `pressure` events seen, in order.
    pub pressure: Vec<String>,
    /// The `disk` events seen, in order: whether it is full, and the bytes free for containers.
    pub disk: Vec<(bool, u64)>,
    /// The anonymous volumes this client made, by container and then by the path they are mounted at: see
    /// [`Client::anonymous_volumes`].
    anonymous: BTreeMap<String, BTreeMap<String, String>>,
    /// The `socket-connection` events seen and not yet taken: the socket's host path, the ticket to connect
    /// with, and the container when the agent could tell.
    pub socket_connections: Vec<(String, StreamTicket, Option<String>)>,
    /// Lines on the control connection that were not frames.
    pub noise: Vec<String>,
    /// Why the control connection ended, once it has.
    closed: Option<Fault>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

fn timed_out(what: &str) -> Fault {
    Fault::new(
        ErrorCode::Cancelled,
        format!("timed out waiting for {what}"),
    )
}

fn gone(what: &str, why: impl std::fmt::Display) -> Fault {
    Fault::new(ErrorCode::Cancelled, format!("{what}: {why}"))
}

/// How long one of the client's own threads sleeps in a read before it looks again. macOS (seen on 27.0)
/// sometimes does not wake a read asleep on a Unix socket when the other end shuts down its writing side
/// straight after writing: the end of the stream is there for the next read, but the sleeper is not told. A
/// read that gives up every so often and tries again cannot hang on that. (`spikes/e0-containers/guest-boot/
/// eof-wakeup.c` shows the fault with nothing of ours; notes/HISTORY.md, "The stall".)
pub(crate) const LOOK_AGAIN: Duration = Duration::from_millis(250);

/// Whether a read failed only because its time was up or a signal came: the caller reads again.
pub(crate) fn only_waiting(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

impl Client {
    /// Connects to an agent's control socket; `streams` is its stream socket, connected to at each attach.
    ///
    /// # Errors
    /// The control socket cannot be connected to.
    pub fn connect(control: impl AsRef<Path>, streams: impl AsRef<Path>) -> io::Result<Self> {
        Self::over(UnixStream::connect(control)?, streams.as_ref())
    }

    /// A client over a control connection that is already open.
    ///
    /// # Errors
    /// The connection cannot be duplicated for reading.
    pub fn over(control: UnixStream, streams: &Path) -> io::Result<Self> {
        let (sender, incoming) = channel();
        let (mut reader, to) = (control.try_clone()?, sender.clone());
        let _ = reader.set_read_timeout(Some(LOOK_AGAIN));
        std::thread::spawn(move || {
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let chunk = match reader.read(&mut buffer) {
                    Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(read) => Ok(buffer.get(..read).unwrap_or_default().to_vec()),
                    Err(e) if only_waiting(&e) => continue,
                    Err(e) => Err(e),
                };
                let last = chunk.is_err();
                if to.send(Incoming::Control(chunk)).is_err() || last {
                    return;
                }
            }
        });
        Ok(Self {
            control,
            streams: streams.to_path_buf(),
            incoming,
            sender,
            decoder: Decoder::new(),
            next_id: 1,
            writers: BTreeMap::new(),
            patience: Duration::from_secs(60),
            hello: None,
            ready: None,
            not_ready: None,
            ready_at: None,
            answers: BTreeMap::new(),
            output: BTreeMap::new(),
            exits: BTreeMap::new(),
            arrivals: std::collections::VecDeque::new(),
            pressure: Vec::new(),
            disk: Vec::new(),
            anonymous: BTreeMap::new(),
            socket_connections: Vec::new(),
            noise: Vec::new(),
            closed: None,
        })
    }

    fn arrived(&mut self, what: String) {
        if self.arrivals.len() >= 10_000 {
            self.arrivals.pop_front();
        }
        self.arrivals.push_back(what);
    }

    fn take_frame(&mut self, line: &[u8], now: Instant) {
        match wire::decode::<Frame>(line) {
            Ok(Frame::Ready(capabilities)) => {
                self.ready = Some(capabilities);
                self.ready_at = Some(now);
            }
            Ok(Frame::NotReady { missing, fault }) => self.not_ready = Some((missing, fault)),
            Ok(Frame::Ok { id, answer }) => {
                let started = if matches!(answer, Answer::Started { .. }) {
                    " started"
                } else {
                    ""
                };
                self.arrived(format!("answer {id}{started}"));
                drop(self.answers.insert(id, Ok(answer)));
            }
            Ok(Frame::Err { id, fault }) => drop(self.answers.insert(id, Err(fault))),
            Ok(Frame::Event(Event::Exited {
                stdio,
                exit_code,
                oom,
                dropped_bytes,
                ..
            })) => {
                self.arrived(format!("exited {}", stdio.0));
                self.exits.insert(
                    stdio.0,
                    Exit {
                        code: exit_code,
                        oom,
                        dropped_bytes,
                    },
                );
            }
            Ok(Frame::Event(Event::Pressure { level })) => self.pressure.push(level),
            Ok(Frame::Event(Event::Disk {
                full,
                disk_free_bytes,
                ..
            })) => self.disk.push((full, disk_free_bytes)),
            Ok(Frame::Event(Event::SocketConnection {
                socket,
                stdio,
                container,
            })) => self.socket_connections.push((socket, stdio, container)),
            Err(_) => match wire::decode::<Hello>(line) {
                Ok(hello) => self.hello = Some(hello),
                Err(_) => self.noise.push(String::from_utf8_lossy(line).into_owned()),
            },
        }
    }

    fn take(&mut self, incoming: Incoming, what: &str) -> Result<(), Fault> {
        let now = Instant::now();
        match incoming {
            Incoming::Control(Ok(chunk)) => {
                let mut lines = Vec::new();
                self.decoder
                    .push(&chunk, |line| lines.extend(line.ok().map(<[u8]>::to_vec)));
                for line in lines {
                    self.take_frame(&line, now);
                }
            }
            Incoming::Control(Err(e)) => {
                // Remembered, not returned at once: what the streams still have in flight comes first.
                let why = format!("the control connection closed while waiting for {what}");
                self.closed = Some(gone(&why, e));
            }
            Incoming::Output {
                ticket,
                channel,
                bytes,
                count,
            } => {
                let output = self.output.entry(ticket).or_default();
                output.first_byte.get_or_insert(now);
                output.received += count;
                output.merged.extend(bytes.iter().copied());
                match channel {
                    Channel::Stdout => output.stdout.extend(bytes),
                    Channel::Stderr => output.stderr.extend(bytes),
                }
            }
            Incoming::End { ticket } => {
                self.output.entry(ticket.clone()).or_default().ended = true;
                self.writers.remove(&ticket);
            }
        }
        Ok(())
    }

    /// Takes in what the agent says until `done` says so, for at most [`Client::patience`].
    ///
    /// # Errors
    /// The wait timed out, or the control connection closed; the fault says which, and what was waited for.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) -> Result<(), Fault> {
        let deadline = Instant::now() + self.patience;
        while !done(self) {
            let mut left = deadline.saturating_duration_since(Instant::now());
            if self.closed.is_some() {
                // The agent will say nothing more on the control connection; the streams get a moment to end.
                left = left.min(Duration::from_millis(500));
            }
            match self.incoming.recv_timeout(left) {
                Ok(incoming) => self.take(incoming, what)?,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(self.closed.clone().unwrap_or_else(|| timed_out(what)));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(gone(what, "the client's queue closed"));
                }
            }
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let sent = self
            .control
            .write_all(bytes)
            .and_then(|()| self.control.flush());
        sent.map_err(|e| gone("writing to the agent", e))
    }

    /// Sends the engine's hello and waits for the agent's `ready`.
    ///
    /// # Errors
    /// The agent refused (a kernel that lacks a feature, a protocol it does not speak), or did not answer.
    pub fn handshake(&mut self) -> Result<Capabilities, Fault> {
        let hello = Hello {
            proto: GUEST_PROTO,
            peer: "engine".to_owned(),
            version: String::new(),
            stream: None,
        };
        self.write(&wire::encode(&hello)?)?;
        self.until("the agent's ready frame", |c| {
            c.ready.is_some() || c.not_ready.is_some() || c.answers.contains_key(&0)
        })?;
        if let Some((_, fault)) = &self.not_ready {
            return Err(fault.clone());
        }
        // An error no request asked for (id 0): the agent could not read our hello, or speaks another protocol.
        if let Some(Err(fault)) = self.answers.remove(&0) {
            return Err(fault);
        }
        self.ready
            .clone()
            .ok_or_else(|| timed_out("the agent's ready frame"))
    }

    /// Sends one request and waits for its answer.
    ///
    /// # Errors
    /// The agent's fault, or no answer in time.
    pub fn call(&mut self, op: Op) -> Result<Answer, Fault> {
        // What an engine does about anonymous volumes around a `start` and a `release`: see `anonymous`.
        let op = self.with_named_volumes(op)?;
        let released = match &op {
            Op::Release { container, .. } => Some(container.clone()),
            _ => None,
        };
        let answer = self.call_as_it_is(op);
        if let (Ok(_), Some(container)) = (&answer, released) {
            self.forget_anonymous_volumes(&container);
        }
        answer
    }

    /// Sends one request exactly as given and waits for its answer: [`Client::call`] without what it does
    /// about anonymous volumes, for a test of what the agent says to a plan the engine did not finish.
    ///
    /// # Errors
    /// The agent's fault, or no answer in time.
    pub fn call_as_it_is(&mut self, op: Op) -> Result<Answer, Fault> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&wire::encode(&Request { id, op })?)?;
        self.until(&format!("the answer to request {id}"), |c| {
            c.answers.contains_key(&id)
        })?;
        self.answers
            .remove(&id)
            .unwrap_or_else(|| Err(timed_out("an answer")))
    }

    /// Waits until the process of `ticket` has ended and, if its stream is attached to, the stream has too.
    ///
    /// # Errors
    /// It did not end in time.
    pub fn wait_exit(&mut self, ticket: &StreamTicket) -> Result<Exit, Fault> {
        let key = ticket.0.clone();
        self.until(&format!("the exit of {key}"), |c| {
            c.exits.contains_key(&key) && c.output.get(&key).is_none_or(|o| o.ended)
        })?;
        self.exits
            .get(&key)
            .copied()
            .ok_or_else(|| timed_out("an exit"))
    }

    /// Waits until the output of `ticket` satisfies `found`.
    ///
    /// # Errors
    /// It did not in time.
    pub fn wait_output(
        &mut self,
        ticket: &StreamTicket,
        found: impl Fn(&Output) -> bool,
    ) -> Result<(), Fault> {
        let key = ticket.0.clone();
        self.until(&format!("output of {key}"), |c| {
            c.output.get(&key).is_some_and(&found)
        })
    }

    /// What `ticket`'s standard output holds so far, as text.
    #[must_use]
    pub fn stdout(&self, ticket: &StreamTicket) -> String {
        self.output
            .get(&ticket.0)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }

    /// What `ticket`'s standard error holds so far, as text.
    #[must_use]
    pub fn stderr(&self, ticket: &StreamTicket) -> String {
        self.output
            .get(&ticket.0)
            .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
            .unwrap_or_default()
    }
}

mod anonymous;
mod archive;
pub mod engine;
mod sockets;
mod streams;

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
