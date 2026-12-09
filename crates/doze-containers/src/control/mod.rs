//! The control protocol's server: `doze_containers_proto::control` over a Unix socket.
//!
//! One thread reads a connection's requests. A request that answers from stored state is answered on that
//! thread, in the order asked; one that may take time (a start, a stop, a pull, a stream of events) gets a
//! thread of its own, so a connection can have any number in flight, and `cancel` reaches them through a flag.
//! A connection whose hello carries a ticket is not a request connection at all: after the engine's hello it is
//! the bytes the ticket stands for.

mod ops;
mod said;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use doze_containers_proto::control::{
    Answer, Event, EventKind, Frame, FrameBody, Greeting, Hello, NeedsYouView, Op, Request,
};
use doze_containers_proto::{CONTROL_PROTO, ErrorCode, Fault, wire};
use doze_fs::fs::Fs;

use crate::engine::{Engine, Ticket};
use crate::state::{Happening, What};
use crate::streams::{AttachOptions, LogOptions, attach, bridge, send_logs};

/// One connection's writing side, shared by the threads that answer on it.
#[derive(Clone)]
pub(crate) struct Out(Arc<Mutex<UnixStream>>);

impl Out {
    pub(crate) fn frame(&self, id: u64, body: FrameBody) -> bool {
        let Ok(line) = wire::encode(&Frame { id, body }) else {
            return false;
        };
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(&line)
            .is_ok()
    }
}

type Cancels = Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>;

/// The engine's hello: its protocol and version, and no client name (as the stack daemon's).
fn our_hello() -> Greeting {
    Greeting {
        hello: Hello {
            proto: CONTROL_PROTO,
            version: env!("CARGO_PKG_VERSION").into(),
            ..Hello::default()
        },
    }
}

/// Serves one connection until it closes. `first` is what was already read from it (the listener reads a byte
/// to tell this protocol from HTTP).
pub fn serve<F: Fs>(engine: &Arc<Engine<F>>, stream: UnixStream, first: Vec<u8>) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    // Every read of the client waits in `poll` (`readable`): a half-close must not leave this thread asleep.
    let read_half = crate::readable::Waited(read_half);
    let mut reader = BufReader::new(std::io::Cursor::new(first).chain(read_half));
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let out = Out(Arc::new(Mutex::new(stream)));
    let hello = match wire::decode::<Greeting>(line.as_bytes()) {
        Ok(Greeting { hello }) if hello.proto == CONTROL_PROTO => hello,
        Ok(Greeting { hello }) => {
            let message = format!(
                "this engine speaks control protocol {CONTROL_PROTO}, not {}",
                hello.proto
            );
            out.frame(0, FrameBody::Err(Fault::new(ErrorCode::Protocol, message)));
            return;
        }
        Err(fault) => {
            out.frame(0, FrameBody::Err(fault));
            return;
        }
    };
    // A lookup of one of the engine's `.doze` names (doze-names `prewake`): start the VM now, answer the hello, and
    // nothing more; the connection that follows wakes the container.
    if hello.client == crate::engine::names::PREWAKE_CLIENT && hello.stream.is_none() {
        engine.wake_early("dns");
        let _ = wire::encode(&our_hello()).map(|l| {
            out.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write_all(&l)
        });
        return;
    }
    if let Some(ticket) = hello.stream {
        let Some(what) = engine.redeem(&ticket) else {
            out.frame(
                0,
                FrameBody::Err(Fault::new(
                    ErrorCode::NotFound,
                    "no such stream, or it was opened before",
                )),
            );
            return;
        };
        let _ = wire::encode(&our_hello()).map(|l| {
            out.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write_all(&l)
        });
        crate::asker::as_client(&hello.client, || byte_stream(engine, what, &out, reader));
        return;
    }
    let _ = wire::encode(&our_hello()).map(|l| {
        out.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(&l)
    });
    requests(engine, &out, reader, &hello.client);
}

/// The `stats` streams open on one connection. While any is, the connection does not keep the daemon (it gives back
/// the hold `serve::connection` took for it), so a `doze top` left open lets the engine exit idle (cli/DESIGN.md
/// section 7: a meter is not a use). Its other requests hold the daemon while they are in flight, as always.
struct Meters<F: Fs> {
    engine: Arc<Engine<F>>,
    /// Streams open, and whether the connection has ended (its hold is then the reading thread's to give back).
    open: Arc<Mutex<(u32, bool)>>,
}

impl<F: Fs> Clone for Meters<F> {
    fn clone(&self) -> Self {
        Self {
            engine: Arc::clone(&self.engine),
            open: Arc::clone(&self.open),
        }
    }
}

impl<F: Fs> Meters<F> {
    fn new(engine: &Arc<Engine<F>>) -> Self {
        Self {
            engine: Arc::clone(engine),
            open: Arc::default(),
        }
    }

    fn opened(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.0 += 1;
        if open.0 == 1 && !open.1 {
            self.engine.idle();
        }
    }

    fn closed(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.0 = open.0.saturating_sub(1);
        if open.0 == 0 && !open.1 {
            self.engine.busy();
        }
    }

    /// The connection has ended: the hold its streams gave back is taken again, so that the reading thread's
    /// `idle` gives back exactly one, whenever the streams end.
    fn ended(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if open.0 > 0 && !open.1 {
            self.engine.busy();
        }
        open.1 = true;
    }
}

fn requests<F: Fs>(engine: &Arc<Engine<F>>, out: &Out, mut reader: impl BufRead, client: &str) {
    let client: Arc<str> = Arc::from(if client.is_empty() { "control" } else { client });
    let cancels: Cancels = Arc::default();
    let meters = Meters::new(engine);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let request = match wire::decode::<Request>(line.as_bytes()) {
            Ok(request) => request,
            Err(fault) => {
                // The id is read by hand so that a request with an unknown op is refused under its own id.
                let id = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| v.get("id").and_then(serde_json::Value::as_u64))
                    .unwrap_or(0);
                out.frame(id, FrameBody::Err(fault));
                continue;
            }
        };
        if let Op::Cancel { target } = request.op {
            if let Some(flag) = cancels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&target)
            {
                flag.store(true, Ordering::Relaxed);
            }
            continue;
        }
        dispatch(engine, out, (&cancels, &meters), &client, request);
    }
    // The connection is gone: everything it had in flight is cancelled.
    meters.ended();
    for flag in cancels
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
    {
        flag.store(true, Ordering::Relaxed);
    }
}

fn dispatch<F: Fs>(
    engine: &Arc<Engine<F>>,
    out: &Out,
    (cancels, meters): (&Cancels, &Meters<F>),
    client: &Arc<str>,
    request: Request,
) {
    said::log_op(client, &request.op);
    if ops::is_quick(&request.op) {
        let body = match crate::asker::as_client(client, || ops::quick(engine, request.op)) {
            Ok(answer) => FrameBody::Ok(answer),
            Err(fault) => FrameBody::Err(fault),
        };
        out.frame(request.id, body);
        return;
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    cancels
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(request.id, Arc::clone(&cancelled));
    let (engine, out, cancels) = (Arc::clone(engine), out.clone(), Arc::clone(cancels));
    let client = Arc::clone(client);
    if let Op::Stats { interval_ms } = request.op {
        meters.opened();
        let closing = meters.clone();
        let spawned = std::thread::Builder::new()
            .name("control-stats".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                ops::stats(&engine, &out, request.id, interval_ms, &cancelled);
                closing.closed();
                cancels
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&request.id);
            });
        if spawned.is_err() {
            meters.closed();
        }
        return;
    }
    let _ = std::thread::Builder::new()
        .name("control-op".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            engine.busy();
            crate::asker::as_client(&client, || {
                ops::slow(&engine, &out, request.id, request.op, &cancelled);
            });
            engine.idle();
            cancels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&request.id);
        });
}

/// A logged happening as the control protocol's event, with the container's state as it is now.
pub(crate) fn event_of<F: Fs>(engine: &Engine<F>, happening: &Happening) -> Option<Event> {
    let kind = match &happening.what {
        What::Engine => EventKind::Engine(engine.engine_view()),
        What::Container { id } => {
            EventKind::Container(Box::new(engine.view(&engine.inspect(id).ok()?)))
        }
        What::ContainerRemoved { id } => EventKind::ContainerRemoved { id: id.clone() },
        What::ExecExited { stream, exit_code } => EventKind::ExecExited {
            stream: stream.clone(),
            exit_code: *exit_code,
        },
        What::Pull(progress) => EventKind::Pull(progress.clone()),
        What::Wake {
            cause,
            took_ms,
            stages,
            container,
            client,
        } => EventKind::Wake {
            cause: cause.clone(),
            took_ms: *took_ms,
            stages: stages.clone(),
            container: container.clone(),
            client: client.clone(),
        },
        // A notice that ended is sent with the sentence it takes back. A line logged before that sentence was
        // kept (by an engine before this one) has none, and is not sent: as then.
        What::NeedsYou {
            kind,
            subject,
            fault,
            was,
            details,
            since_ms,
        } => EventKind::NeedsYou(NeedsYouView {
            fault: fault.clone().or_else(|| was.clone())?,
            kind: kind.clone(),
            subject: subject.clone(),
            cleared: fault.is_none(),
            since_ms: *since_ms,
            details: details.clone(),
        }),
        What::Other => return None,
    };
    Some(Event {
        seq: happening.seq,
        at_ms: happening.at_nanos / 1_000_000,
        kind,
    })
}

/// What ends the client's connection from the reading side (a detach).
fn closer(out: &Out) -> crate::streams::Closer {
    let closing = out
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .try_clone();
    Box::new(move || {
        if let Ok(stream) = &closing {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    })
}

/// A stream connection: from here on it is bytes.
fn byte_stream<F: Fs>(
    engine: &Arc<Engine<F>>,
    what: Ticket,
    out: &Out,
    reader: impl BufRead + Send + 'static,
) {
    let Ok(mut to_client) = out
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .try_clone()
    else {
        return;
    };
    engine.busy();
    match what {
        Ticket::Logs {
            container,
            follow,
            tail,
            timestamps,
        } => {
            let framed = engine.inspect(&container).is_ok_and(|c| !c.request.tty);
            let options = LogOptions {
                follow,
                tail,
                timestamps,
                framed,
                ..LogOptions::default()
            };
            let probe = to_client.try_clone();
            let gone = move || probe.as_ref().is_ok_and(crate::docker::http::peer_gone);
            let _ = send_logs(engine, &container, &options, &mut to_client, &gone);
        }
        Ticket::Attach { container } => {
            let _ = engine.rouse(&container, crate::engine::Trigger::Attach);
            let hub = engine.hub_of(&container);
            let tty = engine.inspect(&container).is_ok_and(|c| c.request.tty);
            // ctrl-p, ctrl-q with a terminal, as Docker's default.
            let keys = if tty { vec![0x10, 0x11] } else { Vec::new() };
            let options = AttachOptions {
                stdin: true,
                output: true,
                detach_keys: keys,
            };
            attach(
                &hub,
                options,
                Box::new(to_client),
                Box::new(reader),
                closer(out),
            );
        }
        Ticket::Exec { exec } => match engine.exec_start(&exec) {
            Ok(stream) => bridge(
                stream,
                Box::new(to_client),
                Box::new(hangs_up(engine, &exec, reader)),
                Vec::new(),
                closer(out),
                Box::new(|| {}),
            ),
            Err(fault) => {
                let _ = writeln!(to_client, "{}", fault.message);
            }
        },
    }
    let _ = out
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .shutdown(std::net::Shutdown::Both);
    engine.idle();
}

/// A client's input to an exec, which hangs up on a process with a terminal when the client goes.
fn hangs_up<F: Fs>(
    engine: &Arc<Engine<F>>,
    exec: &str,
    reader: impl std::io::Read + Send + 'static,
) -> crate::engine::HangsUp<impl std::io::Read + Send + 'static> {
    let (engine, exec) = (Arc::clone(engine), exec.to_owned());
    crate::engine::HangsUp::new(reader, Box::new(move || engine.exec_hang_up(&exec)))
}

pub(crate) fn done() -> Answer {
    Answer::Done {}
}
