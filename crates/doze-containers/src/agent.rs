//! The engine's end of the guest protocol: one control connection to the agent, and a stream connection per
//! process whose input and output the engine carries.
//!
//! Behind a trait so that the engine's tests run against an agent made of a few maps.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::{Answer, Capabilities, Event, Frame, Op, PortDial, Request};

/// The agent's dial port (vsock).
const DIAL_PORT: u32 = 10_242;
/// The agent's control port (vsock).
const CONTROL_PORT: u32 = 10_240;
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket, wire};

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

impl Duplex for UnixStream {
    fn split(&self) -> io::Result<Box<dyn Duplex>> {
        Ok(Box::new(self.try_clone()?))
    }
    fn close_write(&self) {
        let _ = self.shutdown(Shutdown::Write);
    }
    fn close(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
    fn unix(&self) -> Option<UnixStream> {
        self.try_clone().ok()
    }
}

/// The agent, as the engine uses it.
pub trait Agent: Send + Sync {
    /// Sends one request and waits for its answer.
    ///
    /// # Errors
    /// The agent's fault, or `internal` if the connection ended first.
    fn call(&self, op: Op) -> Result<Answer, Fault>;
    /// Opens the stream of a process started with this ticket.
    ///
    /// # Errors
    /// The agent refuses the ticket, or cannot be reached.
    fn open_stream(&self, ticket: &StreamTicket) -> Result<Box<dyn Duplex>, Fault>;
    /// A session to `port` of a container on the agent's dial port, its `PortDial` line written (with
    /// `wait_ms`, how long the port may take to listen) and `first` (the client's first bytes, if any) as its
    /// first frame: no request per connection. What it reads first is the agent's answer, [`DIAL_CONNECTED`]
    /// or an `err` line. `None` when there is no such road (an older helper or agent, or a fake one), or no
    /// connection could be had in time: the caller takes another road.
    ///
    /// [`DIAL_CONNECTED`]: doze_containers_proto::guest::DIAL_CONNECTED
    fn dial_port(
        &self,
        _container: &str,
        _port: u16,
        _first: &[u8],
        _wait_ms: u64,
    ) -> Option<crate::handover::Handed> {
        None
    }
    /// What the agent said about itself.
    fn capabilities(&self) -> Capabilities;
    /// Closes the control connection.
    fn close(&self);
}

type Waiting = Mutex<HashMap<u64, Sender<Result<Answer, Fault>>>>;

/// The real agent, over the two Unix sockets the VMM helper puts in front of the guest's vsock ports.
pub struct AgentLink {
    control: Mutex<UnixStream>,
    streams: PathBuf,
    /// Connections to the agent's dial port, made by the helper ahead of need.
    ports: Option<crate::handover::Handover>,
    /// The helper's hold on the control connection, when it handed it over.
    _control: Option<crate::handover::Kept>,
    /// Whether streams go as sessions on the dial port (the agent says it takes them).
    sessions: bool,
    waiting: Arc<Waiting>,
    next: AtomicU64,
    capabilities: Capabilities,
}

impl std::fmt::Debug for AgentLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentLink")
            .field("streams", &self.streams)
            .finish_non_exhaustive()
    }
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
    /// Connects, greets the agent and waits for its `ready`. Everything the agent says unasked afterwards goes
    /// to `events`, and so does the end of the connection.
    ///
    /// # Errors
    /// `wake-failed` if the agent cannot be reached or does not answer within `patience`; the agent's own fault
    /// if it says `not-ready`.
    pub fn connect(
        control: &Path,
        streams: &Path,
        patience: Duration,
        events: Sender<AgentEvent>,
    ) -> Result<Arc<Self>, Fault> {
        let wake = |e: io::Error| {
            Fault::new(
                ErrorCode::WakeFailed,
                format!("cannot reach the agent: {e}"),
            )
        };
        // The control connection handed over by the helper, so that no copy of the helper's is on it (two thread
        // wake-ups a message, each way); through its copying bridge with an older helper. Its messages are
        // lines and it never half-closes, so the framework's lost half-close does not touch it; the helper keeps
        // its own descriptor of it for as long as `kept` lives.
        let handed = crate::handover::Kept::connect(
            &streams.with_file_name("vsock.sock"),
            CONTROL_PORT,
            patience,
        );
        let (mut stream, kept) = match handed {
            Some((stream, kept)) => (stream, Some(kept)),
            None => (UnixStream::connect(control).map_err(wake)?, None),
        };
        stream.set_read_timeout(Some(patience)).map_err(wake)?;
        stream.write_all(&wire::encode(&hello())?).map_err(wake)?;
        let mut reader = BufReader::with_capacity(64 * 1024, stream.try_clone().map_err(wake)?);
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
        // `DOZE_STREAMS_ROAD=bridge` keeps streams on the helper's bridge, for measurements.
        let sessions = capabilities
            .features
            .iter()
            .any(|f| f == doze_containers_proto::guest::STREAM_SESSIONS)
            && std::env::var("DOZE_STREAMS_ROAD").as_deref() != Ok("bridge");
        let waiting: Arc<Waiting> = Arc::default();
        let link = Arc::new(Self {
            control: Mutex::new(stream),
            streams: streams.to_owned(),
            ports: crate::handover::Handover::open(&streams.with_file_name("vsock.sock"), DIAL_PORT),
            _control: kept,
            sessions,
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
fn read_frames(mut reader: BufReader<UnixStream>, waiting: &Waiting, events: &Sender<AgentEvent>) {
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
    fn call_untraced(&self, op: Op) -> Result<Answer, Fault> {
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
        rx.recv()
            .unwrap_or_else(|_| Err(gone("before it answered")))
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
        let answer = self.call_untraced(op);
        if let Some(name) = name {
            crate::util::trace(format_args!("agent {name}"), began);
        }
        answer
    }

    /// A session on the agent's dial port when the agent takes them and a connection is had in time (framed:
    /// the ends do not depend on the framework's half-close; no copy of the helper's in the way); else a
    /// connection to the stream port through the helper's bridge.
    fn open_stream(&self, ticket: &StreamTicket) -> Result<Box<dyn Duplex>, Fault> {
        let host = |e: io::Error| {
            Fault::new(
                ErrorCode::Internal,
                format!("cannot open a stream to the agent: {e}"),
            )
        };
        let mut ours = hello();
        ours.stream = Some(ticket.clone());
        let opening = wire::encode(&ours)?;
        let session = self
            .sessions
            .then(|| self.ports.as_ref()?.take(Duration::from_millis(100)))
            .flatten();
        if let Some(session) = session {
            session.stream().write_all(&opening).map_err(host)?;
            let stream = crate::framed::Framed::new(session).map_err(host)?;
            return answered(Box::new(stream), host);
        }
        let mut stream = UnixStream::connect(&self.streams).map_err(host)?;
        stream.write_all(&opening).map_err(host)?;
        answered(Box::new(stream), host)
    }

    fn dial_port(
        &self,
        container: &str,
        port: u16,
        first: &[u8],
        wait_ms: u64,
    ) -> Option<crate::handover::Handed> {
        let session = self.ports.as_ref()?.take(Duration::from_millis(100))?;
        let mut opening = wire::encode(&PortDial {
            container: container.to_owned(),
            port,
            wait_ms,
        })
        .ok()?;
        if !first.is_empty() {
            doze_containers_proto::frames::push_frame(&mut opening, first);
        }
        let mut out = session.stream();
        out.write_all(&opening).ok()?;
        Some(session)
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn close(&self) {
        let _ = self
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown(Shutdown::Both);
    }
}
