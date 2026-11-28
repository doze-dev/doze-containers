//! The agent's loops: the control connection (which may come and go), the stream connections, and the reaper.

use std::ffi::CString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::{Frame, Request};
use doze_containers_proto::wire::{self, Decoder};
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello};
use rustix::process::{WaitOptions, WaitStatus, wait};
use rustix::system::{RebootCommand, reboot};

use crate::agent::Agent;
use crate::ids::Layout;
use crate::link::{CONTROL_PORT, Link, MAX_HELLO, STREAM_PORT, stream_hello};
use crate::linux::channel::Channel;
use crate::linux::conn::{Conn, Listener};
use crate::linux::greet::greeting;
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
    drop(agent);
    channel.answer(&answer);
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

/// One stream connection: its hello, then the process it names, or a refusal in one line.
fn stream(conn: Conn, registry: &Registry) {
    conn.read_within(Some(HELLO_WITHIN));
    let ticket = match first_line(&conn) {
        Some(line) => stream_hello(&line),
        None => Err(Fault::new(
            ErrorCode::Invalid,
            "a stream connection must open with a hello",
        )),
    };
    conn.read_within(None);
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
    let hello = Hello {
        proto: GUEST_PROTO,
        peer: "agent".to_owned(),
        version: String::new(),
        stream: None,
    };
    let greeting = wire::encode(&hello).unwrap_or_default();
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

/// What the agent serves on, and with.
pub(crate) struct Setup {
    layout: Layout,
    exe: CString,
    /// Whether layers arrive as block devices (the VM), which is where EROFS is a must.
    block_layers: bool,
    control: Listener,
    streams: Listener,
    /// The data disk: where it is mounted, none, or why the one that is there was refused.
    data: Result<Option<PathBuf>, Fault>,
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
fn serve(setup: Setup, channel: &Arc<Channel>) -> bool {
    let Setup {
        layout,
        exe,
        block_layers,
        mut control,
        mut streams,
        data,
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
    let (runtime, volumes) = LinuxRuntime::new(layout.clone(), registry.clone(), exe, wake);
    let (greeting, refusal) = greeting(&layout, block_layers, disk.or(volumes));
    let attachable = registry.clone();
    let shared: Shared = Arc::new(Mutex::new(Agent::new(runtime)));
    {
        let (shared, channel) = (shared.clone(), channel.clone());
        std::thread::spawn(move || reaper(&shared, &channel, &woken));
    }
    std::thread::spawn(move || {
        while let Ok(Some((_, conn))) = streams.accept() {
            let registry = registry.clone();
            std::thread::spawn(move || stream(conn, &registry));
        }
    });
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
fn own_exe() -> CString {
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
    let listen = |port, what: &str| {
        Listener::vsock(port).inspect_err(|e| {
            log(&format!(
                "cannot listen for {what} on vsock port {port}: {e}"
            ))
        })
    };
    let (Ok(control), Ok(streams)) = (
        listen(CONTROL_PORT, "the engine"),
        listen(STREAM_PORT, "streams"),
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
        data: crate::linux::datadisk::mount_disk(),
    };
    serve(setup, &channel);
    // The answer to `shutdown` was the agent's last frame; give the transport a moment to carry it.
    std::thread::sleep(Duration::from_millis(20));
    crate::linux::datadisk::unmount();
    power_off()
}

fn usage() -> ExitCode {
    eprintln!(
        "doze-guest: `--listen DIR` (control.sock and streams.sock in DIR) or `--stdio --streams SOCKET`, with --state DIR, --cgroup DIR, --data DIR and --exe PATH"
    );
    ExitCode::from(64)
}

/// A child of the engine on a Linux host: the protocol on Unix sockets, or on standard input and output.
pub(crate) fn hosted(args: &[String]) -> ExitCode {
    let mut layout = Layout {
        state: "/run/doze-guest".into(),
        cgroups: "/sys/fs/cgroup/doze".into(),
        data: None,
    };
    let mut data = Ok(None);
    let (mut exe, mut stdio, mut listen, mut streams) = (own_exe(), false, None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        if flag == "--stdio" {
            stdio = true;
            continue;
        }
        match (flag.as_str(), rest.next()) {
            ("--listen", Some(dir)) => listen = Some(PathBuf::from(dir)),
            ("--streams", Some(path)) => streams = Some(PathBuf::from(path)),
            ("--state", Some(dir)) => layout.state = dir.into(),
            ("--cgroup", Some(dir)) => layout.cgroups = dir.into(),
            // A directory that stands for the data disk: on a Linux host the engine gives the agent one.
            ("--data", Some(dir)) => {
                data = crate::linux::datadisk::open(std::path::Path::new(dir)).map(Some)
            }
            ("--exe", Some(path)) => exe = CString::new(path.as_str()).unwrap_or(exe),
            _ => return usage(),
        }
    }
    let streams = streams.or_else(|| listen.as_ref().map(|dir| dir.join("streams.sock")));
    let control = match (&listen, stdio) {
        (Some(dir), false) => Listener::unix(&dir.join("control.sock")),
        (None, true) => Ok(Listener::Stdio(false)),
        _ => return usage(),
    };
    let (Ok(control), Some(Ok(streams))) = (control, streams.map(|path| Listener::unix(&path)))
    else {
        eprintln!("doze-guest: cannot listen on the sockets asked for");
        return ExitCode::from(74);
    };
    // Orphans of the containers fall to this process, as they would to process 1.
    let _ = rustix::process::set_child_subreaper(rustix::process::getpid().into());
    let setup = Setup {
        layout,
        exe,
        block_layers: false,
        control,
        streams,
        data,
    };
    serve(setup, &Arc::new(Channel::default()));
    ExitCode::SUCCESS
}
