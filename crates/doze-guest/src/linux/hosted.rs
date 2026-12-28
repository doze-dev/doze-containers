//! The agent on a Linux host: a child of the engine, told by flags where its sockets and its state are.
//!
//! Two kinds of Linux host. The tests' (ring b, a privileged container standing in for the VM) start it with
//! `--stdio` or `--listen` alone and it behaves as in the VM. The engine on a real machine adds `--host`
//! ([`crate::linux::on_host`]), and then the machine is somebody's:
//!
//! - the agent's mounts are its own: it takes a mount namespace of its own first thing, with the host's mounts
//!   propagated in (`slave`) and none of its own (container roots, layers) propagated out. The host's `mount`
//!   shows none of them, and they all go with the agent if it dies;
//! - it sets no clock, trims no file system and turns no host-wide switch (the bridge netfilter calls, IPv6
//!   forwarding) on or off; IPv4 forwarding it does turn on, as Docker does;
//! - its firewall is a table of its own (`doze_containers`) about its own bridges only;
//! - containers a killed agent left running are ended when the next one starts (`--cgroup`'s children), as
//!   Docker ends them when its daemon restarts;
//! - with `--lock PATH` it holds an exclusive lock on PATH for as long as it lives, which is how the engine knows
//!   it is there.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, PoisonError};

use crate::ids::Layout;
use crate::linux::channel::Channel;
use crate::linux::conn::Listener;
use crate::linux::log;
use crate::linux::serve::{Setup, own_exe, serve};

fn usage() -> ExitCode {
    eprintln!(
        "doze-guest: `--listen DIR` (control.sock and streams.sock in DIR) or `--stdio --streams SOCKET`, with --state DIR, --cgroup DIR, --data DIR, --exe PATH, and on a real host --host and --lock PATH"
    );
    ExitCode::from(64)
}

/// The flags, read before anything is done.
#[derive(Default)]
struct Flags {
    stdio: bool,
    host: bool,
    listen: Option<PathBuf>,
    streams: Option<PathBuf>,
    state: Option<PathBuf>,
    cgroup: Option<PathBuf>,
    data: Option<PathBuf>,
    exe: Option<String>,
    uplink: Option<String>,
    lock: Option<PathBuf>,
    layer_mounts: Option<String>,
}

fn flags(args: &[String]) -> Option<Flags> {
    let mut flags = Flags::default();
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--stdio" => flags.stdio = true,
            "--host" => flags.host = true,
            _ => {
                let value = rest.next()?;
                let path = Some(PathBuf::from(value));
                match flag.as_str() {
                    "--listen" => flags.listen = path,
                    "--streams" => flags.streams = path,
                    "--state" => flags.state = path,
                    "--cgroup" => flags.cgroup = path,
                    // A directory that stands for the data disk: on a Linux host the engine gives the agent one.
                    "--data" => flags.data = path,
                    "--exe" => flags.exe = Some(value.clone()),
                    // The interface that leads out of this network namespace: what traffic leaving for the outside
                    // is masqueraded on. (In the VM the agent finds it itself and asks DHCP for its address.)
                    "--uplink" => flags.uplink = Some(value.clone()),
                    "--lock" => flags.lock = path,
                    // What the engine's probe of this kernel found: `file` or `loop` (`linux::layers`).
                    "--layer-mounts" => flags.layer_mounts = Some(value.clone()),
                    _ => return None,
                }
            }
        }
    }
    Some(flags)
}

/// The exclusive lock that says this agent lives. Kept open (and so held) until the process ends.
fn hold_lock(path: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("opening the lock {}: {e}", path.display()))?;
    file.try_lock()
        .map_err(|e| format!("another agent holds {}: {e}", path.display()))?;
    let _ = std::fs::write(path, format!("{}\n", std::process::id()));
    Ok(file)
}

/// A mount namespace of the agent's own, receiving the host's mounts and sending none back.
fn own_mounts() -> Result<(), String> {
    crate::sys::unshare_mounts().map_err(|e| format!("a mount namespace of its own: {e}"))?;
    rustix::mount::mount_change(
        "/",
        rustix::mount::MountPropagationFlags::DOWNSTREAM
            | rustix::mount::MountPropagationFlags::REC,
    )
    .map_err(|e| format!("making its mounts receive-only: {e}"))
}

/// Ends what a killed agent left: every container cgroup under `cgroups` is killed and removed.
fn end_leftovers(cgroups: &Path) {
    let Ok(entries) = std::fs::read_dir(cgroups) else {
        return;
    };
    let mut ended = 0;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.join("cgroup.procs").exists() {
            continue;
        }
        let _ = std::fs::write(dir.join("cgroup.kill"), "1");
        let mut pause = || std::thread::sleep(std::time::Duration::from_micros(500));
        if crate::cgroupfs::remove(&dir, &mut pause).is_ok() {
            ended += 1;
        }
    }
    if ended > 0 {
        log(&format!(
            "ended {ended} container cgroup(s) an agent before this one left in {}",
            cgroups.display()
        ));
    }
}

/// Removes the engine's bridges an agent before this one left (`crate::bridges`): those with no port.
fn end_leftover_bridges() {
    let Ok(mut rtnl) = crate::linux::nl::Rtnl::open() else {
        return;
    };
    let links = rtnl.links().unwrap_or_default();
    let mut removed = Vec::new();
    for bridge in crate::bridges::unheld(&links) {
        let index = bridge.index;
        if rtnl
            .call(|seq| crate::netlink::rtnl::del_link(seq, index))
            .is_ok()
        {
            removed.push(bridge.name.clone());
        }
    }
    if !removed.is_empty() {
        log(&format!(
            "removed bridge(s) an agent before this one left: {}",
            removed.join(", ")
        ));
    }
}

/// What `--host` does before anything else: its own mounts, then the lock. `Err` is the exit code.
fn take_host(flags: &Flags) -> Result<Option<std::fs::File>, ExitCode> {
    super::ON_HOST.store(true, std::sync::atomic::Ordering::Relaxed);
    // First, while this process has one thread: the kernel refuses a new mount namespace to a process whose
    // threads share their file-system context.
    if let Err(why) = own_mounts() {
        log(&format!("cannot run on this host: {why}"));
        return Err(ExitCode::from(71));
    }
    if let Some(method) = &flags.layer_mounts {
        crate::linux::layers::assume(method);
    }
    match &flags.lock {
        Some(path) => hold_lock(path).map(Some).map_err(|why| {
            log(&why);
            ExitCode::from(75)
        }),
        None => Ok(None),
    }
}

/// A child of the engine on a Linux host, or of a test: the protocol on Unix sockets, or on standard input and output.
pub(crate) fn hosted(args: &[String]) -> ExitCode {
    super::CHILD.store(true, std::sync::atomic::Ordering::Relaxed);
    let Some(flags) = flags(args) else {
        return usage();
    };
    let lock = if flags.host {
        match take_host(&flags) {
            Ok(lock) => lock,
            Err(code) => return code,
        }
    } else {
        None
    };
    let layout = Layout {
        state: flags
            .state
            .clone()
            .unwrap_or_else(|| "/run/doze-guest".into()),
        cgroups: flags
            .cgroup
            .clone()
            .unwrap_or_else(|| "/sys/fs/cgroup/doze".into()),
        data: None,
    };
    if flags.host {
        end_leftovers(&layout.cgroups);
        end_leftover_bridges();
    }
    let data = flags
        .data
        .as_ref()
        .map_or(Ok(None), |dir| crate::linux::datadisk::open(dir).map(Some));
    let exe = flags
        .exe
        .as_ref()
        .and_then(|path| CString::new(path.as_str()).ok())
        .unwrap_or_else(own_exe);
    let uplink = crate::linux::uplink::Shared::default();
    if let Some(name) = &flags.uplink {
        uplink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .interface
            .clone_from(name);
    }
    let Some((control, streams)) = listeners(&flags) else {
        return usage();
    };
    let (Ok(control), Ok(streams)) = (control, streams) else {
        eprintln!("doze-guest: cannot listen on the sockets asked for");
        return ExitCode::from(74);
    };
    // Orphans of the containers fall to this process, as they would to process 1.
    let _ = rustix::process::set_child_subreaper(rustix::process::getpid().into());
    let setup = Setup {
        layout,
        exe,
        block_layers: false,
        control,
        streams,
        dial: None,
        data,
        uplink,
    };
    let channel = Arc::new(Channel::default());
    crate::linux::diskwatch::start(&setup.data, &channel);
    // The host's file systems are the host's to trim (fstrim.timer); only a data disk of the agent's own is ours.
    if !flags.host {
        crate::linux::trim::start(&setup.data);
    }
    serve(setup, &channel);
    drop(lock);
    ExitCode::SUCCESS
}

type Listening = std::io::Result<Listener>;

/// The control and stream listeners the flags ask for; `None` for flags that ask for neither or both.
fn listeners(flags: &Flags) -> Option<(Listening, Listening)> {
    let streams = flags
        .streams
        .clone()
        .or_else(|| flags.listen.as_ref().map(|dir| dir.join("streams.sock")))?;
    let control = match (&flags.listen, flags.stdio) {
        (Some(dir), false) => Listener::unix(&dir.join("control.sock")),
        (None, true) => Ok(Listener::Stdio(false)),
        _ => return None,
    };
    Some((control, Listener::unix(&streams)))
}
