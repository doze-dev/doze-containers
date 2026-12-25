//! The requests about a held container's processes, limits and files, as system calls.

use doze_containers_proto::guest::Answer;
use doze_containers_proto::{ErrorCode, Fault};

use super::LinuxRuntime;
use crate::limits;
use crate::linux::archive::Target;
use crate::linux::procs;
use crate::runtime::OpsCall;
use crate::sys;

/// The refusal of a ticket that already names a process's stream.
fn in_use() -> Fault {
    Fault::new(ErrorCode::Conflict, "the stream ticket is in use")
}

impl LinuxRuntime {
    /// Where a stream connection finds an archive that waits for it.
    pub(crate) fn transfers(&self) -> crate::linux::archive::Transfers {
        self.archive.transfers.clone()
    }

    fn target<'a>(&'a self, container: &'a str, pid: Option<u32>) -> Target<'a> {
        Target {
            layout: &self.layout,
            container,
            pid,
            read_only: self.read_only.contains(container),
        }
    }

    /// A ticket for an archive must not be a process's.
    fn free(&self, ticket: &str) -> Result<(), Fault> {
        let registry = self.registry.lock();
        let taken = registry
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(ticket);
        if taken { Err(in_use()) } else { Ok(()) }
    }

    /// A signal to the one process a `start` or an `exec` made. For an `exec` the process the agent tracks
    /// is its own helper, which only waits; the program is the helper's child. A kill (`SIGKILL`) of an exec takes its
    /// whole process group: what its shell started would otherwise run on, and holding its output, keep its end
    /// from being reported.
    fn signal_one(
        &self,
        container: &str,
        pid: u32,
        first: bool,
        signal: i32,
    ) -> Result<Answer, Fault> {
        let gone = || Fault::new(ErrorCode::NotFound, "the process has ended");
        let targets = if first {
            vec![pid]
        } else {
            procs::exec_of(&self.layout.cgroup(container), pid)
        };
        if targets.is_empty() {
            return Err(gone());
        }
        for target in targets {
            let group = !first && signal == libc::SIGKILL && sys::kill_group(target).is_ok();
            match if group {
                Ok(())
            } else {
                sys::kill(target, signal)
            } {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => return Err(gone()),
                Err(e) => {
                    let message = format!("sending signal {signal}: {e}");
                    return Err(Fault::new(ErrorCode::Invalid, message));
                }
            }
        }
        Ok(Answer::Done {})
    }

    /// Everything about a held container's processes, limits and files.
    pub(super) fn ops_call(&mut self, call: OpsCall<'_>) -> Result<Answer, Fault> {
        match call {
            OpsCall::Listening { pid } => Ok(Answer::Listening(listening(pid))),
            OpsCall::Listeners { pid } => Ok(Answer::Listeners(listeners(pid))),
            OpsCall::Top { container } => Ok(Answer::Processes(procs::list(
                &self.layout.cgroup(container),
            ))),
            OpsCall::SignalOne {
                container,
                pid,
                first,
                signal,
            } => self.signal_one(container, pid, first, signal),
            OpsCall::Update { container, files } => {
                limits::apply(&self.layout.cgroup(container), files).map(Answer::Updated)
            }
            OpsCall::Stat {
                container,
                pid,
                path,
            } => self.archive.stat(self.target(container, pid), path),
            OpsCall::Get {
                container,
                pid,
                path,
                stdio,
            } => {
                self.free(&stdio.0)?;
                self.archive
                    .get(self.target(container, pid), path, &stdio.0)
            }
            OpsCall::Put {
                container,
                pid,
                path,
                stdio,
                no_overwrite,
                chown,
            } => {
                self.free(&stdio.0)?;
                let target = self.target(container, pid);
                self.archive
                    .put(target, path, &stdio.0, (no_overwrite, chown))
            }
            OpsCall::Export { container, stdio } => {
                self.free(&stdio.0)?;
                self.archive.export(self.target(container, None), &stdio.0)
            }
            OpsCall::List { pid, ask } => self.archive.list(self.target(&ask.container, pid), ask),
            OpsCall::Read { pid, ask } => self.archive.read(self.target(&ask.container, pid), ask),
            OpsCall::Changes { container, stdio } => {
                let ticket = stdio.map(|ticket| ticket.0.as_str());
                if let Some(ticket) = ticket {
                    self.free(ticket)?;
                }
                let stack = self.stacks.get(container).ok_or_else(|| {
                    Fault::new(
                        ErrorCode::NotFound,
                        format!("No such container: {container}"),
                    )
                })?;
                self.archive.changes(container, stack, ticket)
            }
        }
    }
}

/// The listening TCP ports in the network namespace of `pid`, IPv4 and IPv6 together, lowest first, each once.
/// Its `tcp` and `tcp6` tables, as its own network namespace has them (a table that cannot be read is left out).
fn tables(pid: u32) -> Vec<String> {
    ["tcp", "tcp6"]
        .iter()
        .filter_map(|t| std::fs::read_to_string(format!("/proc/{pid}/net/{t}")).ok())
        .collect()
}

fn listeners(pid: u32) -> doze_containers_proto::guest::Listeners {
    let tables = tables(pid);
    let tables: Vec<&str> = tables.iter().map(String::as_str).collect();
    crate::webprobe::listeners(&tables, doze_containers_proto::guest::LISTENING_MOST)
}

fn listening(pid: u32) -> Vec<u16> {
    let mut ports: Vec<u16> = ["tcp", "tcp6"]
        .iter()
        .filter_map(|t| std::fs::read_to_string(format!("/proc/{pid}/net/{t}")).ok())
        .flat_map(|text| crate::webprobe::listening(&text))
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports.truncate(doze_containers_proto::guest::LISTENING_MOST);
    ports
}
