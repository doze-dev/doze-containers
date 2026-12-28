//! The seam between the protocol and the kernel: everything the agent asks of the system, as a trait.
//!
//! [`crate::agent::Agent`] holds the protocol's rules (what may follow what, which container a process belongs
//! to) and calls a [`Runtime`] to do things. On Linux that is the real one; in the unit tests it is a fake that
//! records, so the rules are tested on any system.

use doze_containers_proto::guest::{
    Answer, ContainerStats, LayerSource, NetworkSpec, ProcessInfo, VolumeListing,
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

    /// Kills everything in the container's cgroup if its first process, `pid`, still runs after `patience`. Answers at
    /// once.
    ///
    /// # Errors
    /// The kernel refused to watch the process.
    fn kill_after(
        &mut self,
        container: &str,
        pid: u32,
        patience: std::time::Duration,
    ) -> Result<(), Fault>;

    /// One look at whether `signal` would reach a process: `None` if it may, the process as `top` lists it if the kernel
    /// would throw it away, nobody if another look may tell (`procinfo::reach`).
    fn unheard(&mut self, _pid: u32, _signal: i32) -> Option<Vec<ProcessInfo>> {
        None
    }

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

    /// Makes an empty volume whose root has this owner and mode, marked anonymous or not.
    ///
    /// # Errors
    /// `unchanged` if it exists; `unsupported` without a data disk; the disk's refusal.
    fn volume_create(
        &mut self,
        name: &str,
        owner: (u32, u32),
        mode: u32,
        anonymous: bool,
    ) -> Result<(), Fault>;

    /// Whether there is a volume of this name that was made anonymous.
    fn volume_anonymous(&mut self, name: &str) -> bool;

    /// Removes a volume and everything in it.
    ///
    /// # Errors
    /// `not-found` if there is none; the disk's refusal.
    fn volume_remove(&mut self, name: &str) -> Result<(), Fault>;

    /// Trims the data disk's file system now; gives the bytes it reported trimmed.
    ///
    /// # Errors
    /// `unsupported` without a data disk; the kernel's refusal.
    fn trim(&mut self) -> Result<u64, Fault> {
        Err(Fault::new(
            doze_containers_proto::ErrorCode::Unsupported,
            "this agent has no data disk to trim",
        ))
    }

    /// The volumes on the data disk (their `used_by` left empty: the agent fills it in), and the disk's size
    /// and free space in bytes.
    ///
    /// # Errors
    /// `unsupported` without a data disk.
    fn volume_list(&mut self, sizes: bool) -> Result<(Vec<VolumeListing>, u64, u64), Fault>;

    /// Clears whatever is left of a container the agent does not hold: its writable layer on the data disk
    /// (the container was removed while the VM was off or asleep). Nothing to report if there is nothing.
    fn forget(&mut self, container: &str);

    /// Everything about networks. The agent has checked the request against what it holds; the runtime does
    /// it. Answers `done` unless the call's documentation says otherwise.
    ///
    /// # Errors
    /// The kernel's refusal; `unsupported` where there is no network to speak of.
    fn net(&mut self, call: NetCall<'_>) -> Result<Answer, Fault>;

    /// Whether the host's files are on the other side of a VM: a bind mount's host source is then found in a
    /// share or refused, never opened as a path of the agent's own. `false` for an agent on a Linux host.
    fn host_is_remote(&self) -> bool {
        false
    }

    /// Everything about the host's files. The agent has checked the request against what it holds; the
    /// runtime does it. Answers `done` unless the call's documentation says otherwise.
    ///
    /// # Errors
    /// The kernel's refusal; `unsupported` where the host is not on the other side of a VM.
    fn host(&mut self, call: HostCall<'_>) -> Result<Answer, Fault> {
        match call {
            // With nothing to tell the child, a start goes on as before.
            HostCall::Binds { binds, .. } if binds.binds.is_empty() => Ok(Answer::Done {}),
            _ => Err(Fault::new(
                doze_containers_proto::ErrorCode::Unsupported,
                "this agent runs on the host itself: there are no shares and no engine socket to stand for",
            )),
        }
    }

    /// Everything about a container's processes, limits and files (`docker top`, `update`, `cp`, `diff`,
    /// `export`). The agent has checked the request against what it holds; the runtime does it.
    ///
    /// # Errors
    /// The kernel's refusal, or Docker's sentence for a path that is not there.
    fn ops(&mut self, call: OpsCall<'_>) -> Result<Answer, Fault> {
        let _ = call;
        Err(Fault::new(
            doze_containers_proto::ErrorCode::Unsupported,
            "this runtime cannot look into a container",
        ))
    }

    /// Waits up to `patience` for everything that runs to end, kills what still does and flushes disks. The caller has
    /// asked the containers to end, answers the request and then powers off.
    ///
    /// # Errors
    /// None that should stop the shutdown; reported for the log.
    fn shutdown(&mut self, patience: std::time::Duration) -> Result<(), Fault>;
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
        /// What the connection carries.
        carries: Carries,
    },
}

/// What a dialled connection carries: the bytes of a TCP connection, or UDP datagrams (framed on the stream
/// as [`crate::datagram`] says).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Carries {
    /// A TCP connection.
    #[default]
    Tcp,
    /// A connected UDP socket.
    Udp,
    /// A TCP connection to a port that may not be listening yet: tried again, in the guest, until it listens
    /// or this many milliseconds have passed.
    TcpWithin(u64),
    /// A connected UDP socket to a port nothing may be bound to yet (a container just woken): made once a
    /// socket of the process with this pid (in its network namespace) is bound to the port, or once this many
    /// milliseconds have passed. A datagram sent before then would be answered "port unreachable" and lost.
    UdpWithin(u64, u32),
}

impl Carries {
    /// What `dial`'s `protocol` field asks for: TCP when it is absent, `tcp` or `udp` when it is there, in
    /// lower case as written. Anything else is `None`, and the agent refuses the request.
    #[must_use]
    pub fn named(protocol: Option<&str>) -> Option<Self> {
        match protocol {
            None | Some("tcp") => Some(Self::Tcp),
            Some("udp") => Some(Self::Udp),
            Some(_) => None,
        }
    }
}

/// One thing to do about the host's files; see [`Runtime::host`].
#[derive(Debug)]
pub enum HostCall<'a> {
    /// Mount the share's device if it is not mounted, and check that the share's directory is there.
    ShareAdd(&'a doze_containers_proto::guest::ShareSpec),
    /// A share is no longer held.
    ShareRemove(&'a doze_containers_proto::guest::ShareSpec),
    /// Where the host sources of the bind mounts of the container's next start are. Roots are relative to
    /// where shares are mounted, and a socket is named by its host path.
    Binds {
        /// The container.
        container: &'a str,
        /// Its host binds, by destination.
        binds: &'a crate::binds::HostBinds,
    },
    /// Listen for connections to the engine's socket, one listening socket for each host path.
    Sockets(&'a [String]),
    /// Listen on `127.0.0.1` in the network namespace of a running container (its first process `pid`) for each
    /// port, every connection announced under the port's name; the container's ports before are closed.
    Ports {
        /// The container.
        container: &'a str,
        /// Its first process.
        pid: u32,
        /// The ports.
        ports: &'a [doze_containers_proto::guest::EnginePort],
    },
    /// Raise a modify event on each path (a share's root, relative to where shares are mounted, and the
    /// path beneath it); `None` is a path in no share. Answers `raised`.
    Touch(&'a [Option<(String, String)>]),
}

/// One thing to do about a container's processes, limits or files; see [`Runtime::ops`]. `pid` is the
/// container's first process when it runs: its files are then looked at as it sees them, mounts and all.
#[derive(Debug)]
pub enum OpsCall<'a> {
    /// The listening TCP ports of the running container whose first process is `pid`, not those on its loopback
    /// alone. Answers `listening`.
    Listening {
        /// Its first process, in the guest's numbering.
        pid: u32,
    },
    /// The listening TCP ports of the running container whose first process is `pid`, split: those on its
    /// interfaces, and those on its loopback alone. Answers `listeners`.
    Listeners {
        /// Its first process, in the guest's numbering.
        pid: u32,
    },
    /// The processes of a running container. Answers `processes`, each without its `stdio`.
    Top {
        /// The container.
        container: &'a str,
    },
    /// Send a signal to the one process a `start` or `exec` made.
    SignalOne {
        /// The container.
        container: &'a str,
        /// The process the agent tracks for it.
        pid: u32,
        /// Whether it is the container's first process. If not, the tracked process only waits for the
        /// real one, which is its child: the signal is for the child.
        first: bool,
        /// The signal.
        signal: i32,
    },
    /// Bring a running container's cgroup to a new plan's files. Answers `updated`.
    Update {
        /// The container.
        container: &'a str,
        /// The new plan's cgroup files.
        files: &'a [(String, String)],
    },
    /// What is at a path. Answers `path`.
    Stat {
        /// The container.
        container: &'a str,
        /// Its first process, if it runs.
        pid: Option<u32>,
        /// The path asked for.
        path: &'a str,
    },
    /// Hold a path ready to be read out as a tar on a stream. Answers `path`.
    Get {
        /// The container.
        container: &'a str,
        /// Its first process, if it runs.
        pid: Option<u32>,
        /// The path asked for.
        path: &'a str,
        /// The stream's ticket.
        stdio: &'a StreamTicket,
    },
    /// Hold a directory ready for a tar to be unpacked into from a stream.
    Put {
        /// The container.
        container: &'a str,
        /// Its first process, if it runs.
        pid: Option<u32>,
        /// The directory asked for.
        path: &'a str,
        /// The stream's ticket.
        stdio: &'a StreamTicket,
        /// Docker's `noOverwriteDirNonDir`.
        no_overwrite: bool,
        /// The user everything unpacked is given to, if any.
        chown: Option<&'a str>,
    },
    /// Hold the container's root ready to be read out as a tar on a stream.
    Export {
        /// The container.
        container: &'a str,
        /// The stream's ticket.
        stdio: &'a StreamTicket,
    },
    /// A directory's entries, for a person browsing them. Answers `files`.
    List {
        /// The container's first process, if it runs.
        pid: Option<u32>,
        /// What was asked.
        ask: &'a doze_containers_proto::files::ListDir,
    },
    /// Part of a regular file. Answers `chunk`.
    Read {
        /// The container's first process, if it runs.
        pid: Option<u32>,
        /// What was asked.
        ask: &'a doze_containers_proto::files::ReadFile,
    },
    /// How the writable layer differs from the image. Answers `changes`, or `done` when the list goes on a
    /// stream.
    Changes {
        /// The container.
        container: &'a str,
        /// The ticket of a stream to send the list on.
        stdio: Option<&'a StreamTicket>,
    },
}
