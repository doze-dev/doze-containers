//! The seam between the protocol and the kernel: everything the agent asks of the system, as a trait.
//!
//! [`crate::agent::Agent`] holds the protocol's rules (what may follow what, which container a process belongs
//! to) and calls a [`Runtime`] to do things. On Linux that is the real one; in the unit tests it is a fake that
//! records, so the rules are tested on any system.

use doze_containers_proto::guest::{
    Answer, ContainerStats, LayerSource, NetworkSpec, VolumeListing,
};
use doze_containers_proto::{Fault, StreamTicket};
use doze_runspec::RunPlan;
use doze_runspec::net::{DnsView, Interface, Policy, Route};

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

    /// How much of a process's output is held for a stream connection that is not there, and how much was
    /// thrown away because the buffer was full: (buffered, dropped), in bytes. Zeros for an unknown stream.
    fn stream(&mut self, stdio: &StreamTicket) -> (u64, u64);

    /// Whether the kernel has killed a process of the container for memory since it started.
    fn oom(&mut self, container: &str) -> bool;

    /// Makes an empty volume whose root has this owner and mode.
    ///
    /// # Errors
    /// `unchanged` if it exists; `unsupported` without a data disk; the disk's refusal.
    fn volume_create(&mut self, name: &str, owner: (u32, u32), mode: u32) -> Result<(), Fault>;

    /// Removes a volume and everything in it.
    ///
    /// # Errors
    /// `not-found` if there is none; the disk's refusal.
    fn volume_remove(&mut self, name: &str) -> Result<(), Fault>;

    /// The volumes on the data disk (their `used_by` left empty: the agent fills it in), and the disk's size
    /// and free space in bytes.
    ///
    /// # Errors
    /// `unsupported` without a data disk.
    fn volume_list(&mut self, sizes: bool) -> Result<(Vec<VolumeListing>, u64, u64), Fault>;

    /// Everything about networks. The agent has checked the request against what it holds; the runtime does
    /// it. Answers `done` unless the call's documentation says otherwise.
    ///
    /// # Errors
    /// The kernel's refusal; `unsupported` where there is no network to speak of.
    fn net(&mut self, call: NetCall<'_>) -> Result<Answer, Fault>;

    /// Kills what still runs and flushes disks. The caller answers the request and then powers off.
    ///
    /// # Errors
    /// None that should stop the shutdown; reported for the log.
    fn shutdown(&mut self) -> Result<(), Fault>;
}

/// One thing to do about networks; see [`Runtime::net`].
#[derive(Debug)]
pub enum NetCall<'a> {
    /// What the VM's own interface has. Answers `uplink`.
    Uplink,
    /// Make a network's bridge.
    Create(&'a NetworkSpec),
    /// Remove a network's bridge.
    Remove(&'a NetworkSpec),
    /// Give a running container one more interface.
    Connect {
        /// The container.
        container: &'a str,
        /// Its first process.
        pid: u32,
        /// The interface to make.
        interface: &'a Interface,
        /// Its default routes from now on.
        routes: &'a [Route],
        /// Its `/etc/hosts` and `/etc/resolv.conf` from now on.
        files: (Option<&'a str>, Option<&'a str>),
    },
    /// Take an interface away from a running container.
    Disconnect {
        /// The container.
        container: &'a str,
        /// Its first process.
        pid: u32,
        /// The interface's name inside it.
        interface: &'a str,
        /// Its default routes from now on.
        routes: &'a [Route],
        /// Its `/etc/hosts` and `/etc/resolv.conf` from now on.
        files: (Option<&'a str>, Option<&'a str>),
    },
    /// Replace what a container's DNS server answers.
    Dns {
        /// The container.
        container: &'a str,
        /// The view from now on.
        view: DnsView,
    },
    /// Replace the firewall.
    Firewall(&'a Policy),
    /// Connect to a container's port and make the connection a stream.
    Dial {
        /// The container.
        container: &'a str,
        /// Its first process.
        pid: u32,
        /// The port.
        port: u16,
        /// The address, when the engine names one.
        address: Option<std::net::IpAddr>,
        /// The stream's ticket.
        stdio: &'a StreamTicket,
    },
}
