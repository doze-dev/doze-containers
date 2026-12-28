//! The agent on Linux: the real runtime, the child that becomes a container's process, and PID 1's duties.
//!
//! One binary, four ways to run, told apart by the first argument:
//!
//! - none, as process 1: the VM's init. Mounts what a system needs, then serves the protocol on two vsock ports.
//! - `--stdio` or `--listen DIR`: a child of the engine on a Linux host. Serves the protocol on standard input
//!   and output, or on Unix sockets in `DIR`; streams on a Unix socket either way.
//! - `--child`: what the agent executes in the process it has just cloned ([`child`]). Not for anyone else.
//! - `-- program args`: the small init of a container that asked for one, mounted at `/sbin/docker-init`
//!   ([`init`]).
//! - `--seccomp-witness KIND -- program args`: a test's tool ([`witness`]): the program under a filter that shows
//!   which architecture the kernel takes its system calls to be.

mod archive;
mod boot;
mod channel;
mod child;
mod conn;
mod copytree;
mod cpuwatch;
mod creds;
mod datadisk;
mod diskwatch;
mod enter;
mod greet;
mod hosted;
mod hostevents;
mod hostports;
mod hostsock;
mod init;
mod layers;
mod memwatch;
mod net;
mod nftsend;
mod nl;
mod pressure;
mod procs;
mod reserve;
mod rootfs;
mod rootmark;
mod rosetta;
mod runtime;
mod serve;
mod shares;
mod stdio;
mod stream;
mod tree;
mod trim;
mod uplink;
mod volume;
mod witness;

use std::process::ExitCode;

use doze_containers_proto::{ErrorCode, Fault};

static ON_HOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this agent runs on a real Linux host (`--host`, as the engine on Linux starts it): the machine is
/// somebody's, so the agent sets no clock, trims no file system, leaves host-wide switches alone and keeps its
/// firewall to its own bridges (`hosted`).
pub(crate) fn on_host() -> bool {
    ON_HOST.load(std::sync::atomic::Ordering::Relaxed)
}

static CHILD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a helper on the Mac answers on the host's vsock ports: in doze's VM, and not for an agent that is some program's
/// child (`--listen`, `--stdio`). Such a machine may have a vsock host all the same, one that lets a connect wait for seconds.
pub(crate) fn has_helper() -> bool {
    !CHILD.load(std::sync::atomic::Ordering::Relaxed)
}

/// One line for whoever watches the console (in the VM) or the agent's standard error (on a Linux host).
pub(crate) fn log(message: &str) {
    eprintln!("doze-guest: {message}");
}

/// A measurement switch: with `DOZE_CONTAINERS_TRACE` in its environment (the daemon's, inherited on a host) the
/// agent logs how long each step of a request took (`stage`, `stages_done`). Off, each call is a load and a branch.
pub(crate) mod trace {
    use std::cell::RefCell;
    use std::fmt::Write as _;
    use std::sync::OnceLock;
    use std::time::Instant;

    thread_local! {
        static STAGES: RefCell<(Option<Instant>, String)> = const { RefCell::new((None, String::new())) };
    }

    fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("DOZE_CONTAINERS_TRACE").is_some())
    }

    /// Starts timing a request's steps on this thread.
    pub(crate) fn begin() {
        if on() {
            STAGES.with(|s| *s.borrow_mut() = (Some(Instant::now()), String::new()));
        }
    }

    /// The step that just ended: its time since the last one.
    pub(crate) fn stage(name: &str) {
        if !on() {
            return;
        }
        STAGES.with(|s| {
            let mut s = s.borrow_mut();
            if let Some(at) = s.0 {
                let _ = write!(s.1, "{name} {} us; ", at.elapsed().as_micros());
                s.0 = Some(Instant::now());
            }
        });
    }

    /// Logs the steps of `what`.
    pub(crate) fn done(what: &str) {
        if !on() {
            return;
        }
        STAGES.with(|s| {
            let mut s = s.borrow_mut();
            if s.0.take().is_some() {
                super::log(&format!("stages of {what}: {}", s.1));
            }
        });
    }
}

/// A kernel refusal as a fault that says what was being done.
pub(crate) fn host(what: impl std::fmt::Display, error: impl std::fmt::Display) -> Fault {
    Fault::new(ErrorCode::Host, format!("{what}: {error}"))
}

/// The process id type the wait calls take, from a number the agent holds.
pub(crate) fn pid(raw: u32) -> Option<rustix::process::Pid> {
    rustix::process::Pid::from_raw(i32::try_from(raw).ok()?)
}

pub(crate) fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let rest = args.get(2..).unwrap_or_default();
    match args.get(1).map(String::as_str) {
        Some("--child") => child::main(),
        Some("--") => init::main(rest),
        Some("--nft-apply") => nftsend::main(rest),
        Some("--seccomp-witness") => witness::main(rest),
        Some("--stdio" | "--listen") => hosted::hosted(args.get(1..).unwrap_or_default()),
        None if std::process::id() == 1 => serve::pid1(),
        _ => {
            eprintln!(
                "doze-guest: the Doze Containers guest agent. It runs as process 1 of the VM, or as `doze-guest --listen DIR [--state DIR] [--cgroup DIR]` under the engine."
            );
            ExitCode::from(64)
        }
    }
}
