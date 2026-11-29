//! `doze-guest --child`: the first moments of a container's process.
//!
//! The agent clones a child and has it execute this binary again at once, because a clone of one thread of a
//! process with several can safely do almost nothing (see `sys::spawn`). This fresh process has one thread and can
//! do anything: it reads what it is to become from descriptor 3, becomes it, and executes the user's program. If
//! anything fails first, it says what on descriptor 4. Both descriptors are close-on-exec, so the agent sees
//! descriptor 4 close, with nothing written, exactly when the program has started. Descriptor 5 is the socket a
//! terminal is handed back over (`stdio::open_terminal`).

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::process::ExitCode;

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{DumpableBehavior, WaitOptions, set_dumpable_behavior, waitpid};

use crate::failure::ChildError;
use crate::linux::creds;
use crate::linux::enter::{join, new_container, terminal};
use crate::linux::tree::failed;
use crate::plan::{ChildConfig, Target};
use crate::sys;

pub(crate) fn main() -> ExitCode {
    let config = File::from(sys::take_fd(3));
    let report = File::from(sys::take_fd(4));
    let handover = sys::take_fd(5);
    let _ = fcntl_setfd(&handover, FdFlags::CLOEXEC);
    let _ = fcntl_setfd(&config, FdFlags::CLOEXEC);
    let _ = fcntl_setfd(&report, FdFlags::CLOEXEC);
    let mut report = Some(report);
    let error = run(config, &handover, &mut report);
    if let Some(mut report) = report {
        let _ = report.write_all(&serde_json::to_vec(&error).unwrap_or_default());
    }
    ExitCode::from(error.exit_code)
}

fn run(mut pipe: File, handover: &OwnedFd, report: &mut Option<File>) -> ChildError {
    let mut json = Vec::new();
    if let Err(e) = pipe.read_to_end(&mut json) {
        return failed("reading the configuration", &e);
    }
    drop(pipe);
    let config: ChildConfig = match serde_json::from_slice(&json) {
        Ok(config) => config,
        Err(e) => return ChildError::other("reading the configuration", e),
    };
    match become_container(&config, handover, report) {
        Ok(root) => creds::run(&config, root.as_fd()),
        Err(error) => error,
    }
}

fn become_container(
    config: &ChildConfig,
    handover: &OwnedFd,
    report: &mut Option<File>,
) -> Result<OwnedFd, ChildError> {
    // Until execve, no process of the container may look into this one (through /proc/<pid>/exe, say): the
    // agent's binary is what runs here.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| crate::linux::tree::refused("prctl", e))?;
    rustix::process::umask(rustix::fs::Mode::empty());
    let _ = rustix::process::setsid();
    match &config.target {
        Target::Root {
            root,
            etc,
            agent,
            volumes,
        } => {
            if let Some(pid) = config.join_net {
                crate::linux::enter::join_net(pid)?;
            }
            new_container(config, [root, etc, agent, volumes], handover)
        }
        Target::Join { pid } => {
            join(*pid)?;
            // The process-id namespace takes effect for children: the child is the process, and this one only
            // waits to pass its exit status on.
            match sys::fork().map_err(|e| failed("fork", &e))? {
                Some(child) => relay(child, report),
                None => {
                    let root = creds::current_root()?;
                    // A controlling terminal can be taken only by a session leader, and the session made
                    // above is led by the process that forked this one.
                    let _ = rustix::process::setsid();
                    if config.plan.process.tty {
                        terminal(root.as_fd(), handover, false)?;
                    }
                    Ok(root)
                }
            }
        }
    }
}

/// Waits for the real process and ends as it ended. The agent watches this process, which it can see; the real
/// one is its only child.
fn relay(child: u32, report: &mut Option<File>) -> ! {
    // Closing our copy of the report pipe lets the agent see the child's execve.
    drop(report.take());
    let code = loop {
        match waitpid(crate::linux::pid(child), WaitOptions::empty()) {
            Ok(Some((_, status))) => {
                if let Some(code) = status.exit_status() {
                    break code;
                }
                if let Some(signal) = status.terminating_signal() {
                    break 128 + signal;
                }
            }
            Ok(None) | Err(rustix::io::Errno::INTR) => {}
            Err(_) => break 255,
        }
    };
    std::process::exit(code)
}
