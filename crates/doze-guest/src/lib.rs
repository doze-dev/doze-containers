//! The Doze Containers guest agent: PID 1 in the VM (or a child of the engine on Linux), and the container runtime.
//!
//! There is no runc, no containerd and no dockerd under this. The engine tells the agent what to mount and what to
//! start over the guest protocol (`doze-containers-proto`); the agent does it with Linux system calls (`clone3`
//! into new namespaces and a cgroup, the new mount API, `pivot_root`, capabilities, `execve`) and reports what
//! exits. It holds no policy: every decision was made on the host by `doze-runspec`, and arrives as data.
//!
//! The crate is in two halves.
//!
//! **Pure, on every system** (and unit-tested on macOS):
//! - [`agent`]: the protocol's rules and the agent's only state, over the [`runtime::Runtime`] trait.
//! - [`link`], [`stdcopy`] and [`backlog`]: the agent's connections (a control channel that may close and come
//!   back, one connection per process's streams), Docker's framing for standard output and error on one
//!   connection, and what is kept of a process's output while nobody is connected.
//! - [`session`]: a process's stream carried as a session of the dial port, in frames (no half-close).
//! - [`datagram`]: UDP datagrams on a stream connection (a UDP `dial`): a two-byte length before each.
//! - [`plan`]: what the agent hands the child it clones: the engine's `doze_runspec::RunPlan` and where things
//!   are on the agent's side.
//! - [`steps`] and [`mountopts`]: the order of everything the child does, and mount options as kernel arguments.
//! - [`mountpoints`]: which mount points a plan needs on the container's own root, for the agent to make out
//!   of the disk's reserve when the data disk is full.
//! - [`cgroupfs`]: a cgroup v2 directory as files under an injected path.
//! - [`failure`]: how a failure before `execve` reaches the engine, in Docker's wording.
//! - [`devfilter`] and [`seccomp`]: what makes a container a boundary. The device rules of the plan as an eBPF
//!   program for the cgroup, and Moby's default system-call profile compiled to a classic-BPF filter. Both are
//!   generated here, pure, and tested against small interpreters.
//! - [`capmask`], [`probe`], [`netlink`], [`ids`]: capability masks, the kernel-feature probe, the one netlink
//!   message, and the names that become paths.
//! - [`diskfull`]: when the data disk counts as full and as having room again, and how often to look.
//! - [`trims`]: when the agent gives the data disk's freed blocks back to the host (a trim after deletes settle).
//! - [`binds`]: bind mounts from the host: the directories the host shares with the VM, and where a host path
//!   is in them.
//! - [`hostwatch`]: for the engine's side of `file-events`: which changes a host watcher reports are news and
//!   which are the echo of the agent's own touch.
//! - [`ext4sb`]: reading the data disk's superblock, to decide whether the agent will mount it. The agent never
//!   formats: the host does, and a disk the agent does not recognise is refused by name and not written to.
//! - [`voldir`]: whether a volume is there, and when what is under its name may be cleared.
//! - [`translate`]: images for another architecture: the `binfmt_misc` line that makes Rosetta the interpreter
//!   of x86-64 programs.
//! - [`zone`]: the doze zone's addresses on a Mac (198.19.0.0/17), which the agent carries through the helper.
//! - [`zonedns`]: a `.doze` name the Mac resolves to its loopback, answered in a container with the router.
//! - [`client`]: the engine's side of the channel, small and blocking, as the tests and the VM harness use it.
//!
//! **Linux only**: `sys` (every `unsafe` block of the crate, each a thin wrapper with its invariant written
//! down) and `linux` (the real runtime, the child, PID 1's duties).

pub mod agent;
pub mod backlog;
pub mod binds;
pub mod bridges;
pub mod capmask;
pub mod cgroupfs;
pub mod changeset;
#[cfg(unix)]
pub mod client;
pub mod cpath;
pub mod cpugrow;
pub mod datagram;
pub mod devfilter;
pub mod dhcp;
pub mod diskfull;
pub mod diskgrow;
pub mod ext4sb;
pub mod failure;
pub mod hostwatch;
pub mod ids;
pub mod limits;
pub mod link;
pub mod memgrow;
pub mod mountopts;
pub mod mountpoints;
pub mod netdev;
pub mod netlink;
pub mod nft;
pub mod plan;
pub mod portsession;
pub mod probe;
pub mod procinfo;
pub mod runtime;
pub mod seccomp;
#[cfg(unix)]
pub mod session;
pub mod stdcopy;
pub mod steps;
pub mod tar;
pub mod translate;
pub mod trims;
pub mod udproad;
#[cfg(unix)]
pub mod voldir;
pub mod webprobe;
pub mod zone;
pub mod zonedns;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod sys;

#[cfg(test)]
mod agent_tests;

/// The binary's entry point: PID 1 of the VM, a child of the engine (`--stdio`), or the first moments of a
/// container's process (`--child`, which the agent runs itself).
#[cfg(target_os = "linux")]
pub fn run_main() -> std::process::ExitCode {
    linux::main()
}

/// The binary's entry point on a system that is not Linux: it says so.
#[cfg(not(target_os = "linux"))]
pub fn run_main() -> std::process::ExitCode {
    eprintln!(
        "doze-guest runs on Linux only: it is the container runtime inside the Doze Containers VM"
    );
    std::process::ExitCode::from(2)
}
