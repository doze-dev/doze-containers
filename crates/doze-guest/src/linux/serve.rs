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
use rustix::process::{WaitId, WaitIdOptions, WaitOptions, WaitStatus, wait, waitid};
use rustix::system::{RebootCommand, reboot};

use crate::agent::Agent;
use crate::ids::Layout;
use crate::link::{CONTROL_PORT, DIAL_PORT, Link, STREAM_PORT};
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
        // Only looked for here, and reaped below under the agent's lock: a process's number is free from then on, and a
        // start in between could be given it before the agent knew that this one had ended.
        match waitid(WaitId::All, WaitIdOptions::EXITED | WaitIdOptions::NOWAIT) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            // No children at all: sleep until the agent starts one.
            Err(_) => match wake.recv() {
                Ok(()) => continue,
                Err(_) => return,
            },
        }
        let mut agent = shared.lock().unwrap_or_else(PoisonError::into_inner);
        // `wait`, not `waitpid(None)`: the latter is "my process group", and every container is its own session.
        let Ok(Some((pid, status))) = wait(WaitOptions::NOHANG) else {
            continue;
        };
        let Some(status) = exit_status(status) else {
            continue;
        };
        let pid = pid.as_raw_nonzero().get().unsigned_abs();
        let Some(ticket) = agent.reaped(pid) else {
            continue;
        };
        let stream = agent.runtime().ended(pid);
        drop(agent);
        let (shared, channel) = (shared.clone(), channel.clone());
        std::thread::spawn(move || {
            if let Some(stream) = stream {
                stream.deliver();
            }
            let frame = shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .exited(&ticket, status);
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
                Err(_) => channel.answer(&crate::agent::refusal(line, fault)),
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

mod streams;

use streams::{Handlers, accept_streams};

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
        for stream in crate::linux::stream::held(&attachable) {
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
        .shutdown(Duration::ZERO);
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
    // Memory the kernel was not started with, added as containers need it.
    crate::linux::memwatch::start();
    // The CPUs the kernel did not bring up, put online while containers wait for one.
    crate::linux::cpuwatch::start();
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
