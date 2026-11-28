//! The seam between the protocol and the kernel: everything the agent asks of the system, as a trait.
//!
//! [`crate::agent::Agent`] holds the protocol's rules (what may follow what, which container a process belongs
//! to) and calls a [`Runtime`] to do things. On Linux that is the real one; in the unit tests it is a fake that
//! records, so the rules are tested on any system.

use doze_containers_proto::guest::{ContainerStats, LayerSource};
use doze_containers_proto::{Fault, StreamTicket};
use doze_runspec::ProcessSpec;

use crate::plan::RunPlan;

/// How a process ended, as `waitpid` tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    /// It exited with this code.
    Code(i32),
    /// This signal killed it.
    Signal(i32),
}

impl ExitStatus {
    /// The exit code as a shell reports it: 128 plus the signal for a kill.
    #[must_use]
    pub fn exit_code(self) -> i32 {
        match self {
            Self::Code(code) => code,
            Self::Signal(signal) => 128_i32.saturating_add(signal),
        }
    }
}

/// What the agent asks of the system. Every method does one thing and reports the kernel's refusal as a fault.
pub trait Runtime {
    /// How many CPUs the guest has (for the default plan's limits).
    fn cpus(&self) -> u32;

    /// Mounts the layers and stacks them into the container's root.
    ///
    /// # Errors
    /// A layer that cannot be found or mounted, or the overlay refused. Nothing is left mounted.
    fn prepare(
        &mut self,
        container: &str,
        layers: &[LayerSource],
        read_only: bool,
    ) -> Result<(), Fault>;

    /// Undoes `prepare`, and removes the container's cgroup.
    ///
    /// # Errors
    /// Something is still in use; what could be undone was, and the call can be made again.
    fn release(&mut self, container: &str) -> Result<(), Fault>;

    /// Starts the container's first process in new namespaces and its own cgroup. Returns its process id.
    ///
    /// # Errors
    /// Anything that fails before the program runs, in Docker's wording where Docker has one.
    fn start(
        &mut self,
        container: &str,
        spec: &ProcessSpec,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault>;

    /// Starts another process in the namespaces and cgroup of the container whose first process is `init`.
    ///
    /// # Errors
    /// As [`Runtime::start`].
    fn exec(
        &mut self,
        container: &str,
        init: u32,
        spec: &ProcessSpec,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault>;

    /// Sends a signal to one process.
    ///
    /// # Errors
    /// The kernel refused (a number that is no signal).
    fn signal(&mut self, pid: u32, signal: i32) -> Result<(), Fault>;

    /// Sends a signal to every process in the container's cgroup.
    ///
    /// # Errors
    /// The cgroup could not be read, or the kernel refused.
    fn signal_all(&mut self, container: &str, signal: i32) -> Result<(), Fault>;

    /// Freezes or thaws the container's cgroup, and waits until the kernel says it is so.
    ///
    /// # Errors
    /// The cgroup refused, or did not get there.
    fn freeze(&mut self, container: &str, frozen: bool) -> Result<(), Fault>;

    /// Sets the size of a process's terminal.
    ///
    /// # Errors
    /// The stream has no terminal.
    fn resize(&mut self, stdio: &StreamTicket, cols: u16, rows: u16) -> Result<(), Fault>;

    /// Sets the wall clock.
    ///
    /// # Errors
    /// The kernel refused.
    fn set_clock(&mut self, unix_nanos: u64) -> Result<(), Fault>;

    /// What the container uses now.
    ///
    /// # Errors
    /// Its cgroup could not be read.
    fn stats(&mut self, container: &str) -> Result<ContainerStats, Fault>;

    /// Whether the kernel has killed a process of the container for memory since it started.
    fn oom(&mut self, container: &str) -> bool;

    /// Kills what still runs and flushes disks. The caller answers the request and then powers off.
    ///
    /// # Errors
    /// None that should stop the shutdown; reported for the log.
    fn shutdown(&mut self) -> Result<(), Fault>;
}
