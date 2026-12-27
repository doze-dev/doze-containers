//! The requests about a container that is already there: its processes (`top`, `signal-process`), its
//! limits (`update`), and its files (`archive-stat`, `archive-get`, `archive-put`, `export`, `changes`, and
//! `list-dir` and `read-file` for a person browsing them).
//!
//! The rules: processes and limits are a running container's; files are any held container's, running or
//! not (its root is mounted from `prepare` to `release`). A ticket must be free before a stream is promised
//! on it. Everything else is the runtime's.

use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};

use super::{Agent, Phase, fault, no_such};
use crate::ids::check_ticket;
use crate::runtime::{OpsCall, Runtime};

/// Whether a request is one of this file's.
pub(super) fn is_ours(op: &Op) -> bool {
    matches!(
        op,
        Op::Top { .. }
            | Op::Listening { .. }
            | Op::Listeners { .. }
            | Op::SignalProcess { .. }
            | Op::Update { .. }
            | Op::ArchiveStat { .. }
            | Op::ArchiveGet { .. }
            | Op::ArchivePut { .. }
            | Op::Export { .. }
            | Op::Changes { .. }
            | Op::ListDir(_)
            | Op::ReadFile(_)
    )
}

impl<R: Runtime> Agent<R> {
    /// The requests about a held container's processes, limits and files.
    pub(super) fn container_op(&mut self, op: Op) -> Result<Answer, Fault> {
        match op {
            Op::Top { container } => self.top(&container),
            Op::Listening { container } => {
                let (pid, _) = self.running(&container)?;
                self.runtime.ops(OpsCall::Listening { pid })
            }
            Op::Listeners { container } => {
                let (pid, _) = self.running(&container)?;
                self.runtime.ops(OpsCall::Listeners { pid })
            }
            Op::SignalProcess { stdio, signal } => self.signal_process(&stdio, signal),
            Op::Update { container, files } => {
                self.running(&container)?;
                // Refused by name here, before the runtime is asked anything.
                crate::limits::check(&files)?;
                self.runtime.ops(OpsCall::Update {
                    container: &container,
                    files: &files,
                })
            }
            Op::ListDir(ask) => {
                let pid = self.held(&ask.container)?;
                crate::cpath::Asked::new(&ask.path)?;
                self.runtime.ops(OpsCall::List { pid, ask: &ask })
            }
            Op::ReadFile(ask) => {
                let pid = self.held(&ask.container)?;
                crate::cpath::Asked::new(&ask.path)?;
                self.runtime.ops(OpsCall::Read { pid, ask: &ask })
            }
            op => self.files_op(op),
        }
    }

    /// The requests about a held container's files.
    fn files_op(&mut self, op: Op) -> Result<Answer, Fault> {
        match op {
            Op::ArchiveStat { container, path } => {
                let pid = self.held(&container)?;
                crate::cpath::Asked::new(&path)?;
                self.runtime.ops(OpsCall::Stat {
                    container: &container,
                    pid,
                    path: &path,
                })
            }
            Op::ArchiveGet {
                container,
                path,
                stdio,
            } => {
                let pid = self.held(&container)?;
                crate::cpath::Asked::new(&path)?;
                self.free_ticket(&stdio)?;
                self.runtime.ops(OpsCall::Get {
                    container: &container,
                    pid,
                    path: &path,
                    stdio: &stdio,
                })
            }
            Op::ArchivePut {
                container,
                path,
                stdio,
                no_overwrite_dir_non_dir,
                chown,
            } => {
                let pid = self.held(&container)?;
                crate::cpath::Asked::new(&path)?;
                self.free_ticket(&stdio)?;
                self.runtime.ops(OpsCall::Put {
                    container: &container,
                    pid,
                    path: &path,
                    stdio: &stdio,
                    no_overwrite: no_overwrite_dir_non_dir,
                    chown: chown.as_deref().filter(|user| !user.is_empty()),
                })
            }
            Op::Export { container, stdio } => {
                self.held(&container)?;
                self.free_ticket(&stdio)?;
                self.runtime.ops(OpsCall::Export {
                    container: &container,
                    stdio: &stdio,
                })
            }
            Op::Changes { container, stdio } => {
                self.held(&container)?;
                if let Some(stdio) = &stdio {
                    self.free_ticket(stdio)?;
                }
                self.runtime.ops(OpsCall::Changes {
                    container: &container,
                    stdio: stdio.as_ref(),
                })
            }
            _ => Err(fault(
                ErrorCode::Internal,
                "not a request about a container",
            )),
        }
    }

    /// A container the agent holds, in any state: its first process when it runs.
    fn held(&self, container: &str) -> Result<Option<u32>, Fault> {
        match self.containers.get(container) {
            None => Err(no_such(container)),
            Some(Phase::Running { pid, .. }) => Ok(Some(*pid)),
            Some(_) => Ok(None),
        }
    }

    /// `top`: the runtime lists the processes; which of them is a `start` or an `exec` is known here. The
    /// process the agent tracks for an `exec` is its own helper, whose only child is the program: so a
    /// listed process whose PARENT is tracked as an exec is that exec's.
    fn top(&mut self, container: &str) -> Result<Answer, Fault> {
        self.running(container)?;
        let Answer::Processes(mut all) = self.runtime.ops(OpsCall::Top { container })? else {
            return Err(fault(ErrorCode::Internal, "top did not list processes"));
        };
        for process in &mut all {
            let own = self.process(process.pid).filter(|p| p.first);
            let exec = self.process(process.ppid).filter(|p| !p.first);
            process.stdio = own
                .or(exec)
                .filter(|tracked| tracked.container == container)
                .map(|tracked| tracked.ticket.clone());
        }
        Ok(Answer::Processes(all))
    }

    /// `signal-process`: the ticket names the process, whichever container it is in.
    fn signal_process(&mut self, stdio: &StreamTicket, signal: i32) -> Result<Answer, Fault> {
        check_ticket(&stdio.0)?;
        // One that was reaped has no number any more to send it to.
        let mut running = self.processes.iter().filter(|p| !p.ended);
        let Some(process) = running.find(|p| p.ticket == *stdio) else {
            return Err(fault(ErrorCode::NotFound, "no process has that stream"));
        };
        self.runtime.ops(OpsCall::SignalOne {
            container: &process.container,
            pid: process.pid,
            first: process.first,
            signal,
        })
    }
}
