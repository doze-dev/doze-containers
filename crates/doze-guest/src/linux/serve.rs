//! The agent's loops: the control connection (which may come and go), the stream connections, and the reaper.

use std::ffi::CString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::{Frame, Request};
use doze_containers_proto::wire::{self, Decoder};
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket};
use rustix::process::{WaitOptions, WaitStatus, wait};
use rustix::system::{RebootCommand, reboot};

use crate::agent::Agent;
use crate::ids::Layout;
use crate::link::{CONTROL_PORT, DIAL_PORT, Link, MAX_HELLO, STREAM_PORT, stream_hello};
use crate::linux::archive::Transfers;
use crate::linux::channel::Channel;
use crate::linux::conn::{Conn, Listener};
use crate::linux::greet::greeting;
use crate::linux::hostsock::Sockets;
use crate::linux::net::Dials;
use crate::linux::runtime::LinuxRuntime;
use crate::linux::stream::Registry;
use crate::linux::{boot, log};
use crate::runtime::{ExitStatus, Runtime as _};

type Shared = Arc<Mutex<Agent<LinuxRuntime>>>;

fn exit_status(status: WaitStatus) -> Option<ExitStatus> {
    if let Some(code) = status.exit_status() {
        return Some(ExitStatus::Code(code));
    }
    status.terminating_signal().map(ExitStatus::Signal)
}

/// Waits for every child, for ever. A process this agent started has its exit reported once its output has been
/// read to its end; any other is an orphan that fell to process 1 (or a child whose start failed), and reaping it
/// is all there is to do. This is the only place that waits, so no exit status can be taken from under the agent.
fn reaper(shared: &Shared, channel: &Arc<Channel>, wake: &Receiver<()>) {
    loop {
        // `wait`, not `waitpid(None)`: the latter is "my process group", and every container is its own session.
        let (pid, status) = match wait(WaitOptions::empty()) {
            Ok(Some(ended)) => ended,
            Ok(None) | Err(rustix::io::Errno::INTR) => continue,
            // No children at all: sleep until the agent starts one.
            Err(_) => match wake.recv() {
                Ok(()) => continue,
                Err(_) => return,
            },
        };
        let Some(status) = exit_status(status) else {
            continue;
        };
        let pid = pid.as_raw_nonzero().get().unsigned_abs();
        let mut agent = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if !agent.tracks(pid) {
            continue;
        }
        let pumps = agent.runtime().ended(pid);
        drop(agent);
        let (shared, channel) = (shared.clone(), channel.clone());
        std::thread::spawn(move || {
            for pump in pumps {
                let _ = pump.join();
            }
            let frame = shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .exited(pid, status);
            if let Some(frame) = frame {
                channel.event(&frame);
            }
        });
    }
}

/// One line from the engine: its hello, or a request. Says whether it was `shutdown`.
fn frame(shared: &Shared, channel: &Channel, line: &[u8], refusal: Option<&Fault>) -> bool {
    let request = match wire::decode::<Request>(line) {
        Ok(request) => request,
        Err(fault) => {
            match wire::decode::<Hello>(line) {
                Ok(hello) if hello.proto == GUEST_PROTO => {}
                Ok(hello) => {
                    let message = format!(
                        "the agent speaks guest protocol {GUEST_PROTO}, the engine {}",
                        hello.proto
                    );
                    channel.answer(&Frame::Err {
                        id: 0,
                        fault: Fault::new(ErrorCode::Protocol, message),
                    });
                }
                Err(_) => channel.answer(&Frame::Err { id: 0, fault }),
            }
            return false;
        }
    };
    if let Some(fault) = refusal {
        channel.answer(&Frame::Err {
            id: request.id,
            fault: fault.clone(),
        });
        return false;
    }
    let mut agent = shared.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = agent.handle(request);
    let done = agent.is_shut_down();
    // The answer goes out BEFORE the lock is let go of. A process that ends within a millisecond of its start
    // has its exit made by the reaper's thread, which needs this lock: written after the lock was dropped, the
    // answer could follow the exit, and an engine that learns of a process from the answer to `start` would
    // be told of its end first and drop it (a `docker run --rm alpine true` that waited for ever).
    channel.answer(&answer);
    drop(agent);
    done
}

/// The first line of a stream connection, read a byte at a time: nothing after the newline is ours to take.
fn first_line(conn: &Conn) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() <= MAX_HELLO {
        if conn.read(&mut byte).ok()? == 0 {
            return None;
        }
        if byte == *b"\n" {
            return Some(line);
        }
        line.extend_from_slice(&byte);
    }
    None
}

/// How long a stream connection may take to say which stream it is.
const HELLO_WITHIN: Duration = Duration::from_secs(10);

/// The handlers of stream connections, by what a ticket names.
#[derive(Clone)]
struct Handlers {
    registry: Registry,
    dials: Dials,
    sockets: Sockets,
    transfers: Transfers,
}

impl Handlers {
    fn of(registry: Registry, (dials, sockets, transfers): (Dials, Sockets, Transfers)) -> Self {
        Self {
            registry,
            dials,
            sockets,
            transfers,
        }
    }
}

/// One stream connection of the stream port: its hello, then [`serve_stream`].
fn stream(conn: Conn, handlers: &Handlers) {
    conn.read_within(Some(HELLO_WITHIN));
    let ticket = match first_line(&conn) {
        Some(line) => stream_hello(&line),
        None => Err(Fault::new(
            ErrorCode::Invalid,
            "a stream connection must open with a hello",
        )),
    };
    conn.read_within(None);
    serve_stream(conn, ticket, handlers);
}

/// The agent's hello on a stream connection.
fn stream_greeting() -> Hello {
    Hello {
        proto: GUEST_PROTO,
        peer: "agent".to_owned(),
        version: String::new(),
        stream: None,
    }
}

/// A stream connection whose hello has been read (on the stream port, or a stream session's handler end): the
/// process its ticket names, or a refusal in one line.
fn serve_stream(conn: Conn, ticket: Result<StreamTicket, Fault>, handlers: &Handlers) {
    let Handlers {
        registry,
        dials,
        sockets,
        transfers,
    } = handlers;
    let greeting = wire::encode(&stream_greeting()).unwrap_or_default();
    // A connection dialled into a container is not a process's stream: it is copied both ways as it is.
    if let Ok(ticket) = &ticket
        && dials.holds(&ticket.0)
        && dials.serve(&ticket.0, &conn, &greeting)
    {
        return;
    }
    // Nor is a connection a container made to the engine's socket.
    if let Ok(ticket) = &ticket
        && sockets.holds(&ticket.0)
        && sockets.serve(&ticket.0, &conn, &greeting)
    {
        return;
    }
    // Nor is an archive of a container's files, out or in.
    if let Ok(ticket) = &ticket
        && transfers.holds(&ticket.0)
        && transfers.serve(&ticket.0, &conn, &greeting)
    {
        return;
    }
    let found = ticket.and_then(|ticket| {
        let held = registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&ticket.0)
            .cloned();
        held.ok_or_else(|| {
            Fault::new(
                ErrorCode::NotFound,
                "no process has that stream, or its output has been delivered",
            )
        })
    });
    let refused = match found {
        Ok(stream) => match conn.try_clone() {
            Ok(spare) => stream
                .attach(conn, &greeting)
                .err()
                .map(|fault| (spare, fault)),
            Err(_) => return,
        },
        Err(fault) => Some((conn, fault)),
    };
    if let Some((conn, fault)) = refused {
        if let Ok(line) = wire::encode(&Frame::Err { id: 0, fault }) {
            let _ = conn.write_all(&line);
        }
        conn.close();
    }
}

/// Takes stream connections (and dial-port ones) for as long as there are any, each on a thread of its own.
fn accept_streams((mut streams, dial): (Listener, Option<Listener>), handlers: Handlers) {
    if let Some(port) = dial {
        let (serving, transfers) = (handlers.clone(), handlers.transfers.clone());
        let greeting = wire::encode(&stream_greeting()).unwrap_or_default();
        let sessions = Arc::new(crate::linux::net::Streams {
            paired: Box::new(move |conn, ticket| serve_stream(conn, ticket, &serving)),
            direct: Box::new(move |ticket, framed, under| {
                transfers.holds(&ticket.0)
                    && transfers.serve_over(&ticket.0, framed, under, &greeting)
            }),
        });
        accept_dials(port, handlers.dials.clone(), sessions);
    }
    std::thread::spawn(move || {
        loop {
            match streams.accept() {
                Ok(Some((_, conn))) => {
                    let handlers = handlers.clone();
                    let _ = std::thread::Builder::new().spawn(move || stream(conn, &handlers));
                }
                Ok(None) => return,
                // Out of descriptors or memory, or a connection gone before it was taken: the port stays. (It
                // used to end here, and with it every stream connection to come.)
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
}

/// Takes dial-port connections, each on a thread of its own (it copies for as long as the connection lasts).
fn accept_dials(mut port: Listener, dials: Dials, sessions: Arc<crate::linux::net::Streams>) {
    std::thread::spawn(move || {
        loop {
            match port.accept() {
                Ok(Some((_, conn))) => {
                    let (dials, sessions) = (dials.clone(), Arc::clone(&sessions));
                    let _ = std::thread::Builder::new()
                        .stack_size(256 * 1024)
                        .spawn(move || crate::linux::net::serve_dial_port(conn, &dials, &sessions));
                }
                Ok(None) => return,
                // Out of descriptors or memory, or a connection gone before it was taken: the port stays.
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
}

/// What the agent serves on, and with.
pub(crate) struct Setup {
    pub(crate) layout: Layout,
    pub(crate) exe: CString,
    /// Whether layers arrive as block devices (the VM), which is where EROFS is a must.
    pub(crate) block_layers: bool,
    pub(crate) control: Listener,
    pub(crate) streams: Listener,
    /// The dial port (the VM); none on a Linux host.
    pub(crate) dial: Option<Listener>,
    /// The data disk: where it is mounted, none, or why the one that is there was refused.
    pub(crate) data: Result<Option<PathBuf>, Fault>,
    /// The VM's own network interface; on a Linux host, nothing (the host has its own).
    pub(crate) uplink: crate::linux::uplink::Shared,
}

/// One control connection, to its end. Says whether the engine asked for `shutdown`.
fn converse(reader: &Conn, shared: &Shared, channel: &Channel, refusal: Option<&Fault>) -> bool {
    let mut decoder = Decoder::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => return false,
            Ok(read) => read,
        };
        let mut lines = Vec::new();
        decoder.push(buffer.get(..read).unwrap_or_default(), |line| {
            lines.push(line.map(<[u8]>::to_vec))
        });
        for line in lines {
            let done = match line {
                Ok(line) => frame(shared, channel, &line, refusal),
                Err(fault) => {
                    channel.answer(&Frame::Err { id: 0, fault });
                    false
                }
            };
            if done {
                return true;
            }
        }
    }
}

/// Serves until the engine says `shutdown` (true), or there will never be another control connection (false:
/// the agent was on standard input, and it ended). A control connection that closes is not an end: the
/// containers run on, their exits are kept, and the next connection is greeted afresh.
#[allow(clippy::too_many_lines)] // WHY: the agent's main loop, read top to bottom; 70 lines before rustfmt laid it out
pub(crate) fn serve(setup: Setup, channel: &Arc<Channel>) -> bool {
    let Setup {
        layout,
        exe,
        block_layers,
        mut control,
        streams,
        dial,
        data,
        uplink,
    } = setup;
    let mut layout = layout;
    let disk = match data {
        Ok(data) => {
            layout.data = data;
            None
        }
        Err(fault) => {
            log(&fault.message);
            Some(fault)
        }
    };
    let registry = Registry::default();
    let (wake, woken) = mpsc::channel();
    let (runtime, volumes) =
        LinuxRuntime::new(layout.clone(), registry.clone(), exe, (wake, uplink));
    let dials = runtime.dials();
    let transfers = runtime.transfers();
    let archives = transfers.clone();
    let dialled = dials.clone();
    let sockets = runtime.sockets().announced_on(channel);
    let to_engine = sockets.clone();
    let (greeting, refusal) = greeting(&layout, block_layers, disk.or(volumes));
    let attachable = registry.clone();
    let shared: Shared = Arc::new(Mutex::new(Agent::new(runtime)));
    {
        let (shared, channel) = (shared.clone(), channel.clone());
        std::thread::spawn(move || reaper(&shared, &channel, &woken));
    }
    accept_streams(
        (streams, dial),
        Handlers::of(registry, (dials, sockets, transfers)),
    );
    loop {
        let (reader, writer) = match control.accept() {
            Ok(Some(conn)) => conn,
            Ok(None) | Err(_) => break,
        };
        channel.open(writer, &greeting);
        let shut_down = converse(&reader, &shared, channel, refusal.as_ref());
        if shut_down {
            return true;
        }
        channel.close();
        // The engine is gone, and its stream connections with it: what its processes print now is kept.
        let held: Vec<_> = attachable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for stream in held {
            stream.detach();
        }
        dialled.close_all();
        archives.close_all();
        to_engine.close_all();
    }
    // The engine is gone and cannot come back. Nothing it started should outlive it.
    let _ = shared
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .runtime()
        .shutdown();
    false
}

/// The agent's binary by a path that names it in every copy of the mount namespace (which `/proc/self/exe`
/// does not: its mount belongs to the namespace the agent was started in).
pub(crate) fn own_exe() -> CString {
    let path = std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().and_then(|p| CString::new(p).ok()));
    path.unwrap_or_else(|| c"/proc/self/exe".to_owned())
}

fn power_off() -> ! {
    rustix::fs::sync();
    let _ = reboot(RebootCommand::PowerOff);
    // Process 1 must never return: the kernel panics if it does. If the power-off was refused, wait for ever.
    loop {
        std::thread::park();
    }
}

/// Process 1 of the VM.
pub(crate) fn pid1() -> ExitCode {
    if let Err(why) = boot::system() {
        log(&format!("cannot set the system up: {why}"));
        power_off();
    }
    crate::linux::creds::raise_own_descriptors();
    let uplink = crate::linux::uplink::start();
    // Images for another architecture, if the host shared a translator; `ready` says how it went.
    let began = std::time::Instant::now();
    let translation = crate::linux::rosetta::start();
    log(&format!(
        "{} ({:?})",
        translation.describe(),
        began.elapsed()
    ));
    let listen = |port, what: &str| {
        Listener::vsock(port).inspect_err(|e| {
            log(&format!(
                "cannot listen for {what} on vsock port {port}: {e}"
            ))
        })
    };
    // The dial port carries every process's stream and every published port's connection (guest protocol 2): an
    // agent without it is of no use to the engine. The stream port stays for the agent's own VM tests' harness.
    let (Ok(control), Ok(streams), Ok(dial)) = (
        listen(CONTROL_PORT, "the engine"),
        listen(STREAM_PORT, "streams"),
        listen(DIAL_PORT, "the dial port"),
    ) else {
        power_off();
    };
    let channel = Arc::new(Channel::default());
    // The VM is the guest whose memory the engine may grow; on a Linux host the engine sees memory itself.
    crate::linux::pressure::start(&channel);
    let layout = Layout {
        state: "/run/doze".into(),
        cgroups: "/sys/fs/cgroup/doze".into(),
        data: None,
    };
    let setup = Setup {
        layout,
        exe: boot::AGENT.to_owned(),
        block_layers: true,
        control,
        streams,
        dial: Some(dial),
        data: crate::linux::datadisk::mount_disk(),
        uplink,
    };
    crate::linux::diskwatch::start(&setup.data, &channel);
    crate::linux::trim::start(&setup.data);
    serve(setup, &channel);
    // The answer to `shutdown` was the agent's last frame; give the transport a moment to carry it.
    std::thread::sleep(Duration::from_millis(20));
    crate::linux::datadisk::unmount();
    power_off()
}
