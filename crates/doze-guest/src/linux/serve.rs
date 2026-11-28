//! The agent's loop: frames in, answers out, and the reaper beside it.

use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};

use doze_containers_proto::guest::{Capabilities, Frame, Request};
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, wire};
use rustix::process::{WaitOptions, WaitStatus, wait};
use rustix::system::{RebootCommand, reboot};

use crate::agent::Agent;
use crate::cgroupfs;
use crate::devfilter;
use crate::ids::Layout;
use crate::link::{Incoming, Link, MuxLink, MuxSink, SharedSink};
use crate::linux::runtime::LinuxRuntime;
use crate::linux::{LOG, boot, log};
use crate::probe::{self, Evidence};
use crate::runtime::ExitStatus;

type Shared = Arc<Mutex<Agent<LinuxRuntime>>>;

fn send<T: serde::Serialize>(sink: &SharedSink, value: &T) {
    match wire::encode(value) {
        Ok(line) => drop(sink.frame(&line)),
        Err(fault) => log(&format!("a frame could not be sent: {}", fault.message)),
    }
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Looks at the kernel. The freezer is looked for in a cgroup made for the purpose, since the root has no
/// `cgroup.freeze` file.
fn evidence(layout: &Layout) -> Evidence {
    let uname = rustix::system::uname();
    let probe_dir = layout.cgroups.join("probe");
    let _ = fs::create_dir_all(&probe_dir);
    let freezer = probe_dir.join("cgroup.freeze").exists();
    let controllers = read(&probe_dir.join("cgroup.controllers").display().to_string());
    let _ = fs::remove_dir(&probe_dir);
    Evidence {
        kernel: uname.release().to_string_lossy().into_owned(),
        machine: uname.machine().to_string_lossy().into_owned(),
        filesystems: read("/proc/filesystems"),
        controllers,
        meminfo: read("/proc/meminfo"),
        cpus: std::thread::available_parallelism()
            .map_or(1, |n| u32::try_from(n.get()).unwrap_or(1)),
        freezer,
        seccomp: PathBuf::from("/proc/sys/kernel/seccomp").exists(),
        // The honest test of the device controller: hand the kernel a program (one that refuses everything)
        // and see whether its verifier takes it. It is never attached.
        device_filter: crate::sys::bpf_load_device_program(&devfilter::bytes(&devfilter::program(
            &[],
        )))
        .is_ok(),
        userns: PathBuf::from("/proc/self/ns/user").exists(),
        binfmt_misc: PathBuf::from("/proc/sys/fs/binfmt_misc").exists(),
    }
}

/// Makes the state directory and the containers' cgroup, with every controller the kernel has turned on for it.
fn ground(layout: &Layout) -> Result<(), Fault> {
    let made = |path: &PathBuf| {
        fs::create_dir_all(path)
            .map_err(|e| Fault::new(ErrorCode::Host, format!("making {}: {e}", path.display())))
    };
    made(&layout.state.join("c"))?;
    made(&layout.cgroups)?;
    if let Some(parent) = layout.cgroups.parent() {
        let _ = cgroupfs::enable_controllers(parent);
    }
    cgroupfs::enable_controllers(&layout.cgroups).map(drop)
}

fn exit_status(status: WaitStatus) -> Option<ExitStatus> {
    if let Some(code) = status.exit_status() {
        return Some(ExitStatus::Code(code));
    }
    status.terminating_signal().map(ExitStatus::Signal)
}

/// Waits for every child, for ever. A process this agent started has its exit reported once its output has been
/// sent; any other is an orphan that fell to process 1 (or a child whose start failed), and reaping it is all
/// there is to do. This is the only place that waits, so no exit status can be taken from under the agent.
fn reaper(shared: &Shared, sink: &SharedSink, wake: &Receiver<()>) {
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
        let (shared, sink) = (shared.clone(), sink.clone());
        std::thread::spawn(move || {
            for pump in pumps {
                let _ = pump.join();
            }
            let frame = shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .exited(pid, status);
            if let Some(frame) = frame {
                send(&sink, &frame);
            }
        });
    }
}

/// One line from the engine: its hello, or a request.
fn frame(shared: &Shared, sink: &SharedSink, line: &[u8], refusal: Option<&Fault>) -> bool {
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
                    send(
                        sink,
                        &Frame::Err {
                            id: 0,
                            fault: Fault::new(ErrorCode::Protocol, message),
                        },
                    );
                }
                Err(_) => send(sink, &Frame::Err { id: 0, fault }),
            }
            return false;
        }
    };
    if let Some(fault) = refusal {
        send(
            sink,
            &Frame::Err {
                id: request.id,
                fault: fault.clone(),
            },
        );
        return false;
    }
    let mut agent = shared.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = agent.handle(request);
    let done = agent.is_shut_down();
    drop(agent);
    send(sink, &answer);
    done
}

/// The agent's first two frames: its hello, then `ready` with what the kernel can do, or the refusal that names
/// what it cannot. Returns the refusal, which is then the answer to every request.
fn announce(sink: &SharedSink, layout: &Layout, block_layers: bool) -> Option<Fault> {
    let grounded = ground(layout);
    let capabilities: Capabilities = probe::capabilities(&evidence(layout));
    let refusal = grounded
        .and_then(|()| probe::check(&capabilities, block_layers))
        .err();
    let version = env!("CARGO_PKG_VERSION").to_owned();
    send(
        sink,
        &Hello {
            proto: GUEST_PROTO,
            peer: "agent".to_owned(),
            version,
            stream: None,
        },
    );
    match &refusal {
        Some(fault) => {
            let missing = probe::missing(&capabilities, block_layers);
            let fault = fault.clone();
            send(sink, &Frame::NotReady { missing, fault });
        }
        None => send(sink, &Frame::Ready(capabilities)),
    }
    refusal
}

/// Serves until the engine says `shutdown` or the channel closes.
fn serve(mut link: impl Link, sink: SharedSink, layout: Layout, exe: CString, block_layers: bool) {
    let refusal = announce(&sink, &layout, block_layers);
    let (wake, woken) = channel();
    let shared: Shared = Arc::new(Mutex::new(Agent::new(LinuxRuntime::new(
        layout,
        sink.clone(),
        exe,
        wake,
    ))));
    {
        let (shared, sink) = (shared.clone(), sink.clone());
        std::thread::spawn(move || reaper(&shared, &sink, &woken));
    }
    loop {
        match link.recv() {
            Ok(Incoming::Frame(line)) => {
                if frame(&shared, &sink, &line, refusal.as_ref()) {
                    return;
                }
            }
            Ok(Incoming::Oversize) => {
                let fault = Fault::new(
                    ErrorCode::Invalid,
                    format!("a line longer than {} bytes", wire::MAX_LINE),
                );
                send(&sink, &Frame::Err { id: 0, fault });
            }
            Ok(Incoming::Input { ticket, bytes }) => {
                shared
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .runtime()
                    .input(&ticket, bytes);
            }
            Ok(Incoming::InputEnd { ticket }) => {
                shared
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .runtime()
                    .input_end(&ticket);
            }
            Ok(Incoming::Closed) | Err(_) => {
                // The engine is gone. Nothing it started should outlive it.
                let _ = crate::runtime::Runtime::shutdown(
                    shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .runtime(),
                );
                return;
            }
        }
    }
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
        eprintln!("doze-guest: cannot set the system up: {why}");
        power_off();
    }
    let (device, shared_console) = match boot::control_device() {
        Ok(found) => found,
        Err(why) => {
            eprintln!("doze-guest: no control channel: {why}");
            power_off();
        }
    };
    let Ok(reader) = device.try_clone() else {
        power_off()
    };
    let Ok(console) = device.try_clone() else {
        power_off()
    };
    let sink: SharedSink = Arc::new(MuxSink::new(device));
    if shared_console {
        let _ = LOG.set(sink.clone());
    }
    // The VM is the guest whose memory the engine may grow; on a Linux host the engine sees memory itself.
    crate::linux::pressure::start(&sink);
    let layout = Layout {
        state: "/run/doze".into(),
        cgroups: "/sys/fs/cgroup/doze".into(),
    };
    serve(
        MuxLink::new(reader),
        sink,
        layout,
        boot::AGENT.to_owned(),
        true,
    );
    // The answer to `shutdown` is the agent's last frame: let it leave the console before the power goes.
    let _ = rustix::termios::tcdrain(&console);
    power_off()
}

/// A child of the engine on a Linux host: the protocol on standard input and output.
pub(crate) fn stdio(args: &[String]) -> ExitCode {
    let mut layout = Layout {
        state: "/run/doze-guest".into(),
        cgroups: "/sys/fs/cgroup/doze".into(),
    };
    let mut exe = own_exe();
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        match (flag.as_str(), rest.next()) {
            ("--state", Some(dir)) => layout.state = dir.into(),
            ("--cgroup", Some(dir)) => layout.cgroups = dir.into(),
            ("--exe", Some(path)) => exe = CString::new(path.as_str()).unwrap_or(exe),
            _ => {
                eprintln!("doze-guest: --stdio takes --state DIR, --cgroup DIR and --exe PATH");
                return ExitCode::from(64);
            }
        }
    }
    // Orphans of the containers fall to this process, as they would to process 1.
    let _ = rustix::process::set_child_subreaper(rustix::process::getpid().into());
    let sink: SharedSink = Arc::new(MuxSink::new(std::io::stdout()));
    // Standard output is the channel; nothing else may write to it.
    let _ = OpenOptions::new().write(true).open("/dev/null");
    serve(MuxLink::new(std::io::stdin()), sink, layout, exe, false);
    ExitCode::SUCCESS
}
