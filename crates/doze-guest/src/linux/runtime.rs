//! The real [`Runtime`]: each call of the protocol as system calls.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::Duration;

use doze_containers_proto::guest::{ContainerStats, LayerSource};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::RunPlan;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::time::{ClockId, Timespec, clock_settime};

use crate::cgroupfs;
use crate::devfilter;
use crate::failure::verdict;
use crate::ids::Layout;
use crate::link::SharedSink;
use crate::linux::stdio::{self, Streams, Wiring};
use crate::linux::{host, rootfs};
use crate::plan::{ChildConfig, Target};
use crate::runtime::Runtime;
use crate::steps::steps;
use crate::sys::{self, Spawn};

/// The namespaces of a new container. Its network namespace has only loopback in this version.
const NAMESPACES: u64 = sys::CLONE_NEWNS
    | sys::CLONE_NEWPID
    | sys::CLONE_NEWIPC
    | sys::CLONE_NEWUTS
    | sys::CLONE_NEWNET
    | sys::CLONE_NEWCGROUP;

pub(crate) struct LinuxRuntime {
    layout: Layout,
    sink: SharedSink,
    /// The agent's own binary, which every child executes first.
    exe: CString,
    /// Tells the reaper that there is a child to wait for.
    wake: Sender<()>,
    streams: BTreeMap<String, Streams>,
    tickets: BTreeMap<u32, String>,
    /// Containers prepared read-only: their root is made read-only at every start, whatever the plan says.
    read_only: BTreeSet<String>,
}

impl std::fmt::Debug for LinuxRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxRuntime")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

/// How long a freeze or thaw may take before the agent says it did not happen. The kernel finishes one in
/// well under a millisecond; this only bounds a kernel that never does.
const FREEZE_WAIT_MS: i32 = 10_000;

/// The contents of a cgroup's `cgroup.events`: at once the first time, then when the kernel signals a change
/// (`POLLPRI` on the open file, which is how kernfs announces one). `None` when the wait ran out.
fn changed(events: &File, first: &mut bool) -> Option<String> {
    if !std::mem::take(first) {
        let mut waiting = [PollFd::new(events, PollFlags::PRI)];
        let timeout = Timespec {
            tv_sec: i64::from(FREEZE_WAIT_MS / 1000),
            tv_nsec: 0,
        };
        match poll(&mut waiting, Some(&timeout)) {
            Ok(ready) if ready > 0 => {}
            _ => return None,
        }
    }
    // Reading through this descriptor is what tells kernfs which change it has seen.
    let mut text = vec![0u8; 256];
    let read = rustix::io::pread(events, &mut text, 0).ok()?;
    Some(String::from_utf8_lossy(text.get(..read)?).into_owned())
}

fn pause() {
    std::thread::sleep(Duration::from_micros(500));
}

/// Loads the plan's device rules as a cgroup device program and attaches it to the container's cgroup.
fn device_filter(
    cgroup: &std::path::Path,
    rules: &[doze_runspec::DeviceRule],
) -> Result<(), Fault> {
    let refused = |e| host("installing the device filter (cgroup BPF)", e);
    let program = sys::bpf_load_device_program(&devfilter::bytes(&devfilter::program(rules)))
        .map_err(refused)?;
    let cgroup = File::open(cgroup).map_err(refused)?;
    sys::bpf_attach_device_program(cgroup.as_fd(), program.as_fd()).map_err(refused)
}

impl LinuxRuntime {
    pub(crate) fn new(layout: Layout, sink: SharedSink, exe: CString, wake: Sender<()>) -> Self {
        Self {
            layout,
            sink,
            exe,
            wake,
            streams: BTreeMap::new(),
            tickets: BTreeMap::new(),
            read_only: BTreeSet::new(),
        }
    }

    /// Bytes from the engine for a process's standard input.
    pub(crate) fn input(&mut self, ticket: &str, bytes: Vec<u8>) {
        if let Some(streams) = self.streams.get(ticket) {
            streams.write(bytes);
        }
    }

    /// The engine closed a process's standard input.
    pub(crate) fn input_end(&mut self, ticket: &str) {
        if let Some(streams) = self.streams.get_mut(ticket) {
            streams.close_input();
        }
    }

    /// A process has ended: its output threads, to be joined before its exit is reported.
    pub(crate) fn ended(&mut self, pid: u32) -> Vec<JoinHandle<()>> {
        let streams = self
            .tickets
            .remove(&pid)
            .and_then(|ticket| self.streams.remove(&ticket));
        streams.map(Streams::finish).unwrap_or_default()
    }

    fn write_etc(&self, container: &str, plan: &RunPlan) -> Result<String, Fault> {
        let etc = self.layout.container(container).join("etc");
        let files = [
            ("hosts", &plan.files.hosts),
            ("hostname", &plan.files.hostname),
            ("resolv.conf", &plan.files.resolv_conf),
        ];
        for (name, content) in files {
            let path = etc.join(name);
            fs::write(&path, content)
                .map_err(|e| host(format!("writing {}", path.display()), e))?;
        }
        Ok(etc.display().to_string())
    }

    /// Clones a child into `cgroup` (and `namespaces`), hands it `config`, and waits until it has either started
    /// the program or said why not.
    fn launch(
        &mut self,
        namespaces: u64,
        cgroup: &std::path::Path,
        config: &ChildConfig,
        ticket: &str,
    ) -> Result<u32, Fault> {
        let spawn_error =
            |what: &str, e: std::io::Error| host(format!("starting the process: {what}"), e);
        let wiring = if config.plan.process.tty {
            stdio::terminal()
        } else {
            stdio::pipes(config.plan.process.open_stdin)
        };
        let mut wiring: Wiring = wiring.map_err(|e| spawn_error("standard streams", e))?;
        let pipe = || rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC);
        let (config_read, config_write) = pipe().map_err(|e| spawn_error("pipe", e.into()))?;
        let (report_read, report_write) = pipe().map_err(|e| spawn_error("pipe", e.into()))?;
        let json = serde_json::to_vec(config)
            .map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
        let cgroup_dir = File::open(cgroup).map_err(|e| spawn_error("opening the cgroup", e))?;

        // The child's descriptors 0 to 5 are put in place from copies numbered above them: the three standard
        // streams, the configuration, the report, and the terminal handover.
        let above = |fd: &OwnedFd| rustix::io::fcntl_dupfd_cloexec(fd, 10);
        let mut fds = wiring.child_above(10).map_err(|e| spawn_error("dup", e))?;
        fds.insert(
            3,
            above(&config_read).map_err(|e| spawn_error("dup", e.into()))?,
        );
        fds.insert(
            4,
            above(&report_write).map_err(|e| spawn_error("dup", e.into()))?,
        );
        let borrowed: Vec<_> = fds.iter().map(AsFd::as_fd).collect();
        let request = Spawn {
            namespaces,
            cgroup: cgroup_dir.as_fd(),
            exe: &self.exe,
            args: &[c"doze-guest", c"--child"],
            fds: &borrowed,
        };
        let pid = sys::spawn(&request).map_err(|e| spawn_error("clone3", e))?;
        let _ = self.wake.send(());
        drop((fds, config_read, report_write, cgroup_dir));

        // A child that dies early closes its end; the write then fails and the report says why, or is empty.
        let _ = File::from(config_write).write_all(&json);
        wiring.settle();
        let streams = wiring.run(ticket, &self.sink);
        let mut report = Vec::new();
        let _ = File::from(report_read).read_to_end(&mut report);
        if let Err(fault) = verdict(&report) {
            // Dropping the streams closes the input; the output threads end with the child.
            drop(streams.finish());
            return Err(fault);
        }
        self.streams.insert(ticket.to_owned(), streams);
        self.tickets.insert(pid, ticket.to_owned());
        Ok(pid)
    }
}

impl Runtime for LinuxRuntime {
    fn prepare(
        &mut self,
        container: &str,
        layers: &[LayerSource],
        read_only: bool,
    ) -> Result<(), Fault> {
        rootfs::prepare(&self.layout, container, layers, read_only)?;
        if read_only {
            self.read_only.insert(container.to_owned());
        }
        Ok(())
    }

    fn release(&mut self, container: &str) -> Result<(), Fault> {
        rootfs::release(&self.layout, container)?;
        self.read_only.remove(container);
        cgroupfs::remove(&self.layout.cgroup(container), &mut pause)
    }

    fn start(
        &mut self,
        container: &str,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        // What this version cannot do is refused here, by name, before anything is made.
        steps(plan)?;
        let cgroup = self.layout.cgroup(container);
        cgroupfs::create(&cgroup, &plan.cgroup.files, &mut pause)?;
        // The device rules go on before anything is in the cgroup: no process of the container ever runs
        // without them. A plan with no rules (a privileged container) gets no filter.
        if !plan.devices.is_empty() {
            device_filter(&cgroup, &plan.devices).inspect_err(|_| {
                let _ = cgroupfs::remove(&cgroup, &mut pause);
            })?;
        }
        let etc = self.write_etc(container, plan)?;
        let root = self.layout.root(container).display().to_string();
        let agent = self.exe.to_string_lossy().into_owned();
        let mut plan = plan.clone();
        plan.mounts.rootfs_read_only |= self.read_only.contains(container);
        let config = ChildConfig {
            target: Target::Root { root, etc, agent },
            plan,
        };
        self.launch(NAMESPACES, &cgroup, &config, &stdio.0)
            .inspect_err(|_| {
                let _ = cgroupfs::remove(&cgroup, &mut pause);
            })
    }

    fn exec(
        &mut self,
        container: &str,
        init: u32,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        let config = ChildConfig {
            target: Target::Join { pid: init },
            plan: plan.clone(),
        };
        self.launch(0, &self.layout.cgroup(container), &config, &stdio.0)
    }

    fn signal(&mut self, pid: u32, signal: i32) -> Result<(), Fault> {
        sys::kill(pid, signal)
            .map_err(|e| Fault::new(ErrorCode::Invalid, format!("sending signal {signal}: {e}")))
    }

    fn signal_all(&mut self, container: &str, signal: i32) -> Result<(), Fault> {
        let cgroup = self.layout.cgroup(container);
        if signal == libc::SIGKILL && cgroupfs::kill_all(&cgroup).is_ok() {
            return Ok(());
        }
        for pid in cgroupfs::pids(&cgroup)? {
            match sys::kill(pid, signal) {
                Ok(()) => {}
                // It ended between the listing and the signal.
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {}
                Err(e) => {
                    return Err(Fault::new(
                        ErrorCode::Invalid,
                        format!("sending signal {signal}: {e}"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn freeze(&mut self, container: &str, frozen: bool) -> Result<(), Fault> {
        let cgroup = self.layout.cgroup(container);
        let events = File::open(cgroup.join("cgroup.events"))
            .map_err(|e| host("opening cgroup.events", e))?;
        let mut first = true;
        cgroupfs::set_frozen(&cgroup, frozen, &mut || changed(&events, &mut first))
    }

    fn resize(&mut self, stdio: &StreamTicket, cols: u16, rows: u16) -> Result<(), Fault> {
        let streams = self.streams.get(&stdio.0);
        let streams =
            streams.ok_or_else(|| Fault::new(ErrorCode::NotFound, "no process has that stream"))?;
        streams
            .resize(cols, rows)
            .map_err(|e| Fault::new(ErrorCode::Invalid, format!("resizing: {e}")))
    }

    fn set_clock(&mut self, unix_nanos: u64) -> Result<(), Fault> {
        let time = Timespec {
            tv_sec: i64::try_from(unix_nanos / 1_000_000_000).unwrap_or(i64::MAX),
            tv_nsec: i64::try_from(unix_nanos % 1_000_000_000).unwrap_or(0),
        };
        clock_settime(ClockId::Realtime, time).map_err(|e| host("setting the clock", e))
    }

    fn stats(&mut self, container: &str) -> Result<ContainerStats, Fault> {
        cgroupfs::stats(&self.layout.cgroup(container), container)
    }

    fn oom(&mut self, container: &str) -> bool {
        cgroupfs::oom_killed(&self.layout.cgroup(container))
    }

    fn shutdown(&mut self) -> Result<(), Fault> {
        if let Ok(entries) = fs::read_dir(&self.layout.cgroups) {
            for entry in entries.flatten().filter(|e| e.path().is_dir()) {
                let _ = cgroupfs::kill_all(&entry.path());
            }
        }
        rustix::fs::sync();
        Ok(())
    }
}
