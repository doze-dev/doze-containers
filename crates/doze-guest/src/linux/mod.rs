//! The agent on Linux: the real runtime, the child that becomes a container's process, and PID 1's duties.
//!
//! One binary, four ways to run, told apart by the first argument:
//!
//! - none, as process 1: the VM's init. Mounts what a system needs, then serves the protocol on the console.
//! - `--stdio`: a child of the engine on a Linux host. Serves the protocol on standard input and output.
//! - `--child`: what the agent executes in the process it has just cloned ([`child`]). Not for anyone else.
//! - `-- program args`: the small init of a container that asked for one, mounted at `/sbin/docker-init`
//!   ([`init`]).

mod boot;
mod child;
mod creds;
mod enter;
mod init;
mod pressure;
mod rootfs;
mod runtime;
mod serve;
mod stdio;
mod tree;

use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use doze_containers_proto::{ErrorCode, Fault};

use crate::link::Sink;

/// Where log lines go once the control channel shares the console with them.
static LOG: OnceLock<Arc<dyn Sink>> = OnceLock::new();

/// One line for whoever watches the console. On a console shared with the control channel it travels as a
/// noise line (it starts with `#`), whole, under the channel's lock.
pub(crate) fn log(message: &str) {
    match LOG.get() {
        Some(sink) => drop(sink.frame(format!("# doze-guest: {message}\n").as_bytes())),
        None => eprintln!("doze-guest: {message}"),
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
        Some("--stdio") => serve::stdio(rest),
        None if std::process::id() == 1 => serve::pid1(),
        _ => {
            eprintln!(
                "doze-guest: the Doze Containers guest agent. It runs as process 1 of the VM, or as `doze-guest --stdio [--state DIR] [--cgroup DIR]` under the engine."
            );
            ExitCode::from(64)
        }
    }
}
