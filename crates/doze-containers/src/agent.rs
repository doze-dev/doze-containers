//! The engine's end of the guest protocol: one control connection to the agent, and a stream connection per
//! process whose input and output the engine carries.
//!
//! Behind a trait so that the engine's tests run against an agent made of a few maps.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::{Answer, Capabilities, Event, Frame, Op, PortDial, Request};
use doze_session::Windows;
use doze_session::unix::{Waited, end};

/// The agent's dial port (vsock).
const DIAL_PORT: u32 = 10_242;
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket, wire};

mod road;

pub use road::Road;
use road::{SESSION_PATIENCE, Streams, control};

/// What the agent says unasked, and the end of its connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// An event of the guest protocol.
    Guest(Event),
    /// The control connection ended: the VM stopped, or died.
    Gone,
}

/// A process's streams: bytes both ways, with a half-close for the end of standard input.
pub trait Duplex: Read + Write + Send {
    /// Another handle on the same connection, so one thread reads while another writes.
    ///
    /// # Errors
    /// The system refuses.
    fn split(&self) -> io::Result<Box<dyn Duplex>>;
    /// Ends the writing direction: the process reads end of file.
    fn close_write(&self);
    /// Ends both directions, waking a thread blocked on a read.
    fn close(&self);
    /// The connection as a Unix socket, when it is one: what a stream must be to be served as a client of the
    /// engine's own API (a container that bound the engine's socket).
    fn unix(&self) -> Option<UnixStream> {
        None
    }
}

/// A plain socket (a Linux host's agent). Not for a bare `UnixStream`, whose reads can sleep through an end on macOS.
impl Duplex for Waited {
    fn split(&self) -> io::Result<Box<dyn Duplex>> {
        Ok(Box::new(Self(self.0.try_clone()?)))
    }
    fn close_write(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Write);
    }
    fn close(&self) {
        end(&self.0);
    }
    fn unix(&self) -> Option<UnixStream> {
        self.0.try_clone().ok()
    }
}

/// How long a published port's connection waits for one to the agent before it takes another road.
const DIAL_PATIENCE: Duration = Duration::from_secs(1);

/// Ends a wait for a stream.
pub type Stop = Box<dyn Fn() + Send>;

/// The agent, as the engine uses it.
pub trait Agent: Send + Sync {
    /// Sends one request and waits for its answer.
    ///
    /// # Errors
    /// The agent's fault, or `internal` if the connection ended first.
    fn call(&self, op: Op) -> Result<Answer, Fault>;
    /// [`Agent::call`] that gives up after `patience`: for a request made while something of the engine's is
    /// held that others queue behind, so that an agent that has stopped answering cannot hold them all.
    ///
    /// # Errors
    /// As [`Agent::call`], and `internal` when no answer came in time (an answer that comes later is dropped).
    fn call_within(&self, op: Op, patience: Duration) -> Result<Answer, Fault>;
    /// Opens the stream of a process started with this ticket.
    ///
    /// # Errors
    /// The agent refuses the ticket, or cannot be reached.
    fn open_stream(&self, ticket: &StreamTicket) -> Result<Box<dyn Duplex>, Fault>;
    /// [`Agent::open_stream`] of a dial that waits: `held` is given what ends the wait from another thread.
    ///
    /// # Errors
    /// As [`Agent::open_stream`], and when the wait was ended.
    fn open_held(
        &self,
        ticket: &StreamTicket,
        held: &dyn Fn(Stop),
    ) -> Result<Box<dyn Duplex>, Fault>;
    /// A session to `port` of a container on the agent's dial port, its `PortDial` line written (with
    /// `wait_ms`, how long the port may take to listen) and `first` (the client's first bytes, if any) as its
    /// first frame: no request per connection. What it reads first is the agent's answer, [`DIAL_CONNECTED`]
    /// or an `err` line. `None` when there is no dial port (a Linux host, or a fake agent), or no connection
    /// could be had in time: the caller takes another road. With it, the windows the line asked for.
    ///
    /// [`DIAL_CONNECTED`]: doze_containers_proto::guest::DIAL_CONNECTED
    fn dial_port(
        &self,
        _container: &str,
        _port: u16,
        _first: &[u8],
        _wait_ms: u64,
    ) -> Option<PortSession> {
        None
    }
    /// What the agent said about itself.
    fn capabilities(&self) -> Capabilities;
    /// Closes the control connection.
    fn close(&self);
}

/// A published port's session, opened, and the windows its line asked for.
pub type PortSession = (crate::handover::Handed, Option<Windows>);

type Waiting = Mutex<HashMap<u64, Sender<Result<Answer, Fault>>>>;

/// The real agent: in the VM through the VMM helper, on a Linux host over its Unix sockets.
pub struct AgentLink {
    control: Mutex<UnixStream>,
    streams: Streams,
    /// The helper's hold on the control connection (the VM only).
    _control: Option<crate::handover::Kept>,
    waiting: Arc<Waiting>,
    next: AtomicU64,
    capabilities: Capabilities,
}

impl std::fmt::Debug for AgentLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let road = match &self.streams {
            Streams::Sessions(_) => "vsock",
            Streams::Unix(_) => "unix",
        };
        f.debug_struct("AgentLink")
            .field("road", &road)
            .finish_non_exhaustive()
    }
}

/// A session's opening line, asking for `windows`.
pub(crate) fn opening_line<T: serde::Serialize>(
    line: &T,
    windows: Option<Windows>,
) -> Result<Vec<u8>, Fault> {
    match windows {
        Some(windows) => wire::encode(&doze_session::Windowed { line, windows }),
        None => wire::encode(line),
    }
}

/// The fault of a request the agent did not answer in the time it was given.
pub(crate) fn unanswered(patience: Duration) -> Fault {
    Fault::new(
        ErrorCode::Internal,
        format!("the agent did not answer in {} s", patience.as_secs_f32()),
    )
}

fn gone(what: &str) -> Fault {
    Fault::new(
        ErrorCode::Internal,
        format!("the agent's connection ended {what}"),
    )
}

fn hello() -> Hello {
    Hello {
        proto: GUEST_PROTO,
        peer: "engine".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        stream: None,
    }
}

fn read_line(reader: &mut impl BufRead, what: &str) -> Result<String, Fault> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(n) if n > 0 => Ok(line),
        Ok(_) => Err(gone(what)),
        Err(e) => Err(Fault::new(
            ErrorCode::WakeFailed,
            format!("no answer from the agent {what}: {e}"),
        )),
    }
}

impl AgentLink {
    /// The windows a session asks for: none of an agent from before them (a VM an older engine left running).
    fn windows(&self) -> Option<Windows> {
        let has = |f: &String| f == doze_session::FEATURE;
        let known = self.capabilities.features.iter().any(has);
        known.then_some(Windows::ASKED)
    }

    /// Connects, greets the agent and waits for its `ready`. Everything the agent says unasked afterwards goes
    /// to `events`, and so does the end of the connection.
    ///
    /// # Errors
    /// `wake-failed` if the agent cannot be reached or does not answer within `patience`; the agent's own fault
    /// if it says `not-ready`.
    pub fn connect(
        road: Road<'_>,
        patience: Duration,
        events: Sender<AgentEvent>,
    ) -> Result<Arc<Self>, Fault> {
        let wake = |e: io::Error| {
            Fault::new(
                ErrorCode::WakeFailed,
                format!("cannot reach the agent: {e}"),
            )
        };
        let (mut stream, kept) = control(road, patience)?;
        stream.set_read_timeout(Some(patience)).map_err(wake)?;
        stream.write_all(&wire::encode(&hello())?).map_err(wake)?;
        let reading = Waited(stream.try_clone().map_err(wake)?);
        let mut reader = BufReader::with_capacity(64 * 1024, reading);
        let theirs: Hello = wire::decode(read_line(&mut reader, "before its hello")?.as_bytes())?;
        if theirs.proto != GUEST_PROTO {
            return Err(Fault::new(
                ErrorCode::Protocol,
                format!(
                    "the agent speaks guest protocol {}, this engine {GUEST_PROTO}",
                    theirs.proto
                ),
            ));
        }
        let capabilities =
            match wire::decode(read_line(&mut reader, "before it was ready")?.as_bytes())? {
                Frame::Ready(capabilities) => capabilities,
                Frame::NotReady { fault, .. } => return Err(fault),
                other => {
                    return Err(Fault::new(
                        ErrorCode::Protocol,
                        format!("the agent's first frame was {other:?}"),
                    ));
                }
            };
        stream.set_read_timeout(None).map_err(wake)?;
        let streams = match road {
            Road::Vsock(helper) => Streams::Sessions(
                crate::handover::Handover::open(helper, DIAL_PORT).ok_or_else(|| {
                    Fault::new(
                        ErrorCode::WakeFailed,
                        "cannot reach the agent's dial port: the VM helper's socket is gone",
                    )
                })?,
            ),
            Road::Unix { streams, .. } => Streams::Unix(streams.to_owned()),
        };
        let waiting: Arc<Waiting> = Arc::default();
        let link = Arc::new(Self {
            control: Mutex::new(stream),
            streams,
            _control: kept,
            waiting: Arc::clone(&waiting),
            next: AtomicU64::new(1),
            capabilities,
        });
        std::thread::Builder::new()
            .name("agent-frames".into())
            .stack_size(256 * 1024)
            .spawn(move || read_frames(reader, &waiting, &events))
            .map_err(wake)?;
        Ok(link)
    }
}

/// The agent's answer on a stream just opened: its hello line, read a byte at a time so that not one byte of the
/// process's output is taken with it; or its refusal.
fn answered(
    mut stream: Box<dyn Duplex>,
    host: impl Fn(io::Error) -> Fault,
) -> Result<Box<dyn Duplex>, Fault> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).map_err(&host)? == 1 && byte != *b"\n" {
        line.push(byte[0]);
        if line.len() > 4096 {
            break;
        }
    }
    if wire::decode::<Hello>(&line).is_ok() {
        return Ok(stream);
    }
    match wire::decode::<Frame>(&line) {
        Ok(Frame::Err { fault, .. }) => Err(fault),
        _ => Err(Fault::new(
            ErrorCode::Internal,
            "the agent did not accept the stream",
        )),
    }
}

/// The reading side: answers go to whoever waits for them, everything else to the engine.
fn read_frames(mut reader: BufReader<Waited>, waiting: &Waiting, events: &Sender<AgentEvent>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {}
            _ => break,
        }
        let Ok(frame) = wire::decode::<Frame>(&line) else {
            continue;
        };
        let (id, answer) = match frame {
            Frame::Ok { id, answer } => (id, Ok(answer)),
            Frame::Err { id, fault } => (id, Err(fault)),
            Frame::Event(event) => {
                let _ = events.send(AgentEvent::Guest(event));
                continue;
            }
            Frame::Ready(_) | Frame::NotReady { .. } => continue,
        };
        let waiter = waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if let Some(waiter) = waiter {
            let _ = waiter.send(answer);
        }
    }
    // Dropping the senders fails every call in flight.
    waiting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    let _ = events.send(AgentEvent::Gone);
}

impl AgentLink {
    fn call_untraced(&self, op: Op, patience: Option<Duration>) -> Result<Answer, Fault> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let line = wire::encode(&Request { id, op })?;
        let (tx, rx) = mpsc::channel();
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let sent = self
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(&line);
        if sent.is_err() {
            self.waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(gone("before the request could be sent"));
        }
        let Some(patience) = patience else {
            return rx
                .recv()
                .unwrap_or_else(|_| Err(gone("before it answered")));
        };
        match rx.recv_timeout(patience) {
            Ok(answer) => answer,
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(gone("before it answered")),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Nobody waits for it any more: a late answer finds no one and is dropped.
                self.waiting
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                Err(unanswered(patience))
            }
        }
    }
}

impl AgentLink {
    /// In the VM a session on the agent's dial port (framed: the ends do not depend on the framework's
    /// half-close; no copy of the helper's in the way); on a Linux host a connection to the stream socket.
    fn open(
        &self,
        ticket: &StreamTicket,
        held: Option<&dyn Fn(Stop)>,
    ) -> Result<Box<dyn Duplex>, Fault> {
        let host = |e: io::Error| {
            Fault::new(
                ErrorCode::Internal,
                format!("cannot open a stream to the agent: {e}"),
            )
        };
        let mut ours = hello();
        ours.stream = Some(ticket.clone());
        let opening = wire::encode(&ours)?;
        match &self.streams {
            Streams::Sessions(ports) => {
                let session = ports.take(SESSION_PATIENCE).ok_or_else(|| {
                    Fault::new(
                        ErrorCode::Internal,
                        format!(
                            "cannot open a stream to the agent: no connection to its dial port within {SESSION_PATIENCE:?}"
                        ),
                    )
                })?;
                let windows = self.windows();
                let opening = opening_line(&ours, windows)?;
                session.stream().write_all(&opening).map_err(host)?;
                if let Some(held) = held {
                    let conn = session.shared();
                    held(Box::new(move || end(&*conn)));
                }
                let stream = crate::framed::Framed::new(session, windows);
                answered(Box::new(stream), host)
            }
            Streams::Unix(path) => {
                let mut stream = UnixStream::connect(path).map_err(host)?;
                stream.write_all(&opening).map_err(host)?;
                if let Some(held) = held {
                    let conn = stream.try_clone().map_err(host)?;
                    held(Box::new(move || end(&conn)));
                }
                answered(Box::new(Waited(stream)), host)
            }
        }
    }
}

impl Agent for AgentLink {
    fn call(&self, op: Op) -> Result<Answer, Fault> {
        let began = std::time::Instant::now();
        let name = crate::util::tracing().then(|| {
            serde_json::to_value(&op)
                .ok()
                .and_then(|v| v.get("op").and_then(|o| o.as_str().map(str::to_owned)))
                .unwrap_or_default()
        });
        let answer = self.call_untraced(op, None);
        if let Some(name) = name {
            crate::util::trace(format_args!("agent {name}"), began);
        }
        answer
    }

    fn call_within(&self, op: Op, patience: Duration) -> Result<Answer, Fault> {
        self.call_untraced(op, Some(patience))
    }

    fn open_stream(&self, ticket: &StreamTicket) -> Result<Box<dyn Duplex>, Fault> {
        self.open(ticket, None)
    }

    fn open_held(
        &self,
        ticket: &StreamTicket,
        held: &dyn Fn(Stop),
    ) -> Result<Box<dyn Duplex>, Fault> {
        self.open(ticket, Some(held))
    }

    fn dial_port(
        &self,
        container: &str,
        port: u16,
        first: &[u8],
        wait_ms: u64,
    ) -> Option<PortSession> {
        let Streams::Sessions(ports) = &self.streams else {
            return None;
        };
        // Long: the road by the VM's address, taken without one, is a state in the Mac's packet filter and more of its
        // network memory for each connection, just when there are too many of them. A road that is gone answers at once.
        let session = ports.take(DIAL_PATIENCE)?;
        let windows = self.windows();
        let line = PortDial {
            container: container.to_owned(),
            port,
            wait_ms,
        };
        let mut opening = opening_line(&line, windows).ok()?;
        if !first.is_empty() {
            doze_containers_proto::frames::push_frame(&mut opening, first);
        }
        let mut out = session.stream();
        out.write_all(&opening).ok()?;
        Some((session, windows))
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn close(&self) {
        end(&*self.control.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

#[cfg(test)]
mod tests;
