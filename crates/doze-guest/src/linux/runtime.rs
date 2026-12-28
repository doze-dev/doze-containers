//! The real [`Runtime`]: each call of the protocol as system calls.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, ContainerStats, LayerSource, VolumeListing};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::RunPlan;
use rustix::time::{ClockId, Timespec, clock_settime};

use crate::cgroupfs;
use crate::ids::Layout;
use crate::linux::net::{Dials, Net};
use crate::linux::stream::{Registry, Stream, held};
use crate::linux::volume::Volumes;
use crate::linux::{host, rootfs, uplink};
use crate::plan::{ChildConfig, Target};
use crate::runtime::{NetCall, Runtime};
use crate::sys::{self};

pub(crate) struct LinuxRuntime {
    layout: Layout,
    /// Where a stream connection finds a process by its ticket.
    registry: Registry,
    /// The agent's own binary, which every child executes first.
    exe: CString,
    /// Tells the reaper that there is a child to wait for.
    wake: Sender<()>,
    /// The stream of every process started and not yet reported as ended, by ticket.
    streams: BTreeMap<String, Arc<Stream>>,
    tickets: BTreeMap<u32, String>,
    /// Containers prepared read-only: their root is made read-only at every start, whatever the plan says.
    read_only: BTreeSet<String>,
    /// What each prepared container's root is stacked from.
    stacks: BTreeMap<String, rootfs::Stack>,
    /// The volumes on the data disk, if there is one.
    volumes: Option<Volumes>,
    /// Networks, interfaces, DNS servers, the firewall.
    net: Net,
    /// The host's shared directories and the sockets that stand for the engine's.
    host: crate::linux::shares::Host,
    /// The first process of each running container, both ways.
    first: BTreeMap<u32, String>,
    pids: BTreeMap<String, u32>,
    /// Archives promised to the engine and under way, and what copy sees of each running container.
    archive: crate::linux::archive::Archive,
}

impl std::fmt::Debug for LinuxRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxRuntime")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

fn pause() {
    std::thread::sleep(Duration::from_micros(500));
}

fn no_data_disk() -> Fault {
    Fault::new(
        ErrorCode::Unsupported,
        "the agent has no data disk, so it has no volumes",
    )
}

impl LinuxRuntime {
    /// A runtime over a layout; a layout with a data disk has volumes. If the volumes directory cannot be made
    /// the runtime has none, and the fault says why.
    pub(crate) fn new(
        layout: Layout,
        registry: Registry,
        exe: CString,
        (wake, uplink): (Sender<()>, uplink::Shared),
    ) -> (Self, Option<Fault>) {
        let (volumes, fault) = match layout.volumes().map(Volumes::open) {
            Some(Ok(volumes)) => (Some(volumes), None),
            Some(Err(fault)) => (None, Some(fault)),
            None => (None, None),
        };
        (
            Self::with(layout, registry, exe, (wake, uplink), volumes),
            fault,
        )
    }

    fn with(
        layout: Layout,
        registry: Registry,
        exe: CString,
        (wake, uplink): (Sender<()>, uplink::Shared),
        volumes: Option<Volumes>,
    ) -> Self {
        let host = crate::linux::shares::Host::new(&layout);
        Self {
            layout,
            registry,
            exe,
            wake,
            streams: BTreeMap::new(),
            tickets: BTreeMap::new(),
            read_only: BTreeSet::new(),
            stacks: BTreeMap::new(),
            volumes,
            net: Net::new(uplink),
            host,
            first: BTreeMap::new(),
            pids: BTreeMap::new(),
            archive: crate::linux::archive::Archive::default(),
        }
    }

    /// Where a stream connection finds a connection dialled into a container.
    pub(crate) fn dials(&self) -> Dials {
        self.net.dials.clone()
    }

    /// Where a stream connection finds a connection a container made to the engine's socket.
    pub(crate) fn sockets(&self) -> crate::linux::hostsock::Sockets {
        self.host.sockets.clone()
    }

    /// A process has been reaped: its stream, to be delivered before its exit is reported.
    pub(crate) fn ended(&mut self, pid: u32) -> Option<Arc<Stream>> {
        // What it deleted (or its container's `--rm`) is given back to the Mac once things settle.
        crate::linux::trim::kick();
        if let Some(container) = self.first.remove(&pid) {
            self.pids.remove(&container);
            self.net.ended(&container);
            self.host.ports.close(&container);
        }
        let stream = self
            .tickets
            .remove(&pid)
            .and_then(|ticket| self.streams.get(&ticket).cloned());
        stream.inspect(|stream| stream.reaped())
    }

    /// Does `what` to the streams of a container whose output is not delivered to its end.
    fn undelivered(&self, container: &str, what: fn(&Stream)) {
        for stream in held(&self.registry) {
            if stream.container == container {
                what(&stream);
            }
        }
    }
}

fn unsent(signal: i32, why: &std::io::Error) -> Fault {
    Fault::new(
        ErrorCode::Invalid,
        format!("sending signal {signal}: {why}"),
    )
}

mod launch;
mod ops;
mod start;

use launch::changed;

impl Runtime for LinuxRuntime {
    fn prepare(
        &mut self,
        container: &str,
        layers: &[LayerSource],
        read_only: bool,
    ) -> Result<(), Fault> {
        let stack = rootfs::prepare(&self.layout, container, layers, read_only)?;
        self.stacks.insert(container.to_owned(), stack);
        if read_only {
            self.read_only.insert(container.to_owned());
        }
        Ok(())
    }

    fn release(&mut self, container: &str) -> Result<(), Fault> {
        // An archive being read or written holds the root open: it ends first.
        self.archive.released(container);
        rootfs::release(&self.layout, container)?;
        self.read_only.remove(container);
        self.stacks.remove(container);
        // Output nobody came for goes with the container.
        self.undelivered(container, Stream::forget);
        self.streams
            .retain(|_, stream| stream.container != container);
        cgroupfs::remove(&self.layout.cgroup(container), &mut pause)
    }

    fn start(
        &mut self,
        container: &str,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        self.start_first(container, plan, stdio)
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
            join_net: None,
            host: crate::binds::HostBinds::default(),
        };
        let cgroup = self.exec_cgroup(container, init);
        match self.launch(0, &cgroup, &config, (container, &stdio.0), None) {
            // The first process moved again between the look and the clone, into a cgroup that now has
            // controllers for its children: look once more.
            Err(fault) if fault.message.contains("Resource busy") => {
                let again = self.exec_cgroup(container, init);
                self.launch(0, &again, &config, (container, &stdio.0), None)
            }
            other => other,
        }
    }

    fn signal(&mut self, pid: u32, signal: i32) -> Result<(), Fault> {
        sys::kill(pid, signal).map_err(|e| unsent(signal, &e))
    }

    fn kill_after(&mut self, container: &str, pid: u32, patience: Duration) -> Result<(), Fault> {
        let refused = |e: rustix::io::Errno| host("watching the process", e);
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw);
        let first = raw.ok_or_else(|| refused(rustix::io::Errno::SRCH))?;
        // By a descriptor: the number may be another process's by then.
        let first = rustix::process::pidfd_open(first, rustix::process::PidfdFlags::empty())
            .map_err(refused)?;
        let cgroup = self.layout.cgroup(container);
        std::thread::Builder::new()
            .name("kill-after".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                let until = Instant::now() + patience;
                loop {
                    let left = until.saturating_duration_since(Instant::now());
                    let left = rustix::time::Timespec {
                        tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
                        tv_nsec: i64::from(left.subsec_nanos()),
                    };
                    let mut watched = [rustix::event::PollFd::new(
                        &first,
                        rustix::event::PollFlags::IN,
                    )];
                    match rustix::event::poll(&mut watched, Some(&left)) {
                        Err(rustix::io::Errno::INTR) => {}
                        Ok(0) => {
                            let _ = cgroupfs::kill_all(&cgroup);
                            return;
                        }
                        _ => return,
                    }
                }
            })
            .map(|_| ())
            .map_err(|e| host("watching the process", e))
    }

    fn unheard(
        &mut self,
        pid: u32,
        signal: i32,
    ) -> Option<Vec<doze_containers_proto::guest::ProcessInfo>> {
        crate::linux::procs::unheard(pid, signal)
    }

    fn signal_all(&mut self, container: &str, signal: i32) -> Result<(), Fault> {
        if signal == libc::SIGKILL {
            // Nobody waits long for what they still had to say.
            self.undelivered(container, Stream::killed);
        }
        let cgroup = self.layout.cgroup(container);
        if signal == libc::SIGKILL && cgroupfs::kill_all(&cgroup).is_ok() {
            return Ok(());
        }
        // Every process of the container, in the cgroups it may have made under its own as well.
        for pid in crate::linux::procs::all_pids(&cgroup) {
            match sys::kill(pid, signal) {
                Ok(()) => {}
                // It ended between the listing and the signal.
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {}
                Err(e) => return Err(unsent(signal, &e)),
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
        // A host keeps its own time (NTP, the user's settings): the engine's clock is the same clock.
        if crate::linux::on_host() {
            return Ok(());
        }
        let time = Timespec {
            tv_sec: i64::try_from(unix_nanos / 1_000_000_000).unwrap_or(i64::MAX),
            tv_nsec: i64::try_from(unix_nanos % 1_000_000_000).unwrap_or(0),
        };
        clock_settime(ClockId::Realtime, time).map_err(|e| host("setting the clock", e))
    }

    fn stats(&mut self, container: &str) -> Result<ContainerStats, Fault> {
        let mut stats = cgroupfs::stats(&self.layout.cgroup(container), container)?;
        if let Some((rx, tx)) = self.net.counters(container) {
            (stats.rx_bytes, stats.tx_bytes) = (Some(rx), Some(tx));
        }
        Ok(stats)
    }

    fn stream(&mut self, stdio: &StreamTicket) -> (u64, u64) {
        let Some(stream) = self.streams.get(&stdio.0) else {
            return (0, 0);
        };
        let held = stream.held();
        if stream.is_reaped() {
            // This is the question the exit's report asks: the last one about this process.
            self.streams.remove(&stdio.0);
        }
        held
    }

    fn forget(&mut self, container: &str) {
        let _ = rootfs::release(&self.layout, container);
        crate::linux::trim::kick();
    }

    fn trim(&mut self) -> Result<u64, Fault> {
        if crate::linux::on_host() {
            return Err(Fault::new(
                ErrorCode::Unsupported,
                "on a Linux host the data directory is on the host's own file system, which the host trims",
            ));
        }
        match &self.layout.data {
            Some(data) => crate::linux::trim::now(data),
            None => Err(Fault::new(
                ErrorCode::Unsupported,
                "this agent has no data disk to trim",
            )),
        }
    }

    fn net(&mut self, call: NetCall<'_>) -> Result<Answer, Fault> {
        self.net_call(call)
    }

    /// Process 1 is the agent in a VM: the host's files are on the other side of it.
    fn host_is_remote(&self) -> bool {
        std::process::id() == 1
    }

    fn ops(&mut self, call: crate::runtime::OpsCall<'_>) -> Result<Answer, Fault> {
        self.ops_call(call)
    }

    fn host(&mut self, call: crate::runtime::HostCall<'_>) -> Result<Answer, Fault> {
        self.host.call(call)
    }

    fn volume_create(
        &mut self,
        name: &str,
        owner: (u32, u32),
        mode: u32,
        anonymous: bool,
    ) -> Result<(), Fault> {
        self.volumes
            .as_ref()
            .ok_or_else(no_data_disk)?
            .create(name, owner, mode, anonymous)
    }

    fn volume_anonymous(&mut self, name: &str) -> bool {
        let volumes = self.volumes.as_ref();
        volumes.is_some_and(|volumes| volumes.is_anonymous(name))
    }

    fn volume_remove(&mut self, name: &str) -> Result<(), Fault> {
        let removed = self.volumes.as_ref().ok_or_else(no_data_disk)?.remove(name);
        crate::linux::trim::kick();
        removed
    }

    fn volume_list(&mut self, sizes: bool) -> Result<(Vec<VolumeListing>, u64, u64), Fault> {
        self.volumes.as_ref().ok_or_else(no_data_disk)?.list(sizes)
    }

    fn oom(&mut self, container: &str) -> bool {
        cgroupfs::oom_killed(&self.layout.cgroup(container))
    }

    fn shutdown(&mut self, patience: Duration) -> Result<(), Fault> {
        let populated = || {
            fs::read_to_string(self.layout.cgroups.join("cgroup.events"))
                .is_ok_and(|events| cgroupfs::keyed(&events, "populated") == Some(1))
        };
        let wait = |patience| {
            let from = Instant::now();
            while populated() && from.elapsed() < patience {
                pause();
            }
        };
        // Where the Mac is shutting down this VM may be killed in the middle of the wait (macOS gives the helper about 3 s),
        // so what containers have written so far goes to the disk meanwhile, and not only at the end.
        if !patience.is_zero() && !crate::linux::on_host() {
            std::thread::spawn(rustix::fs::sync);
        }
        wait(patience);
        if let Ok(entries) = fs::read_dir(&self.layout.cgroups) {
            for entry in entries.flatten().filter(|e| e.path().is_dir()) {
                let _ = cgroupfs::kill_all(&entry.path());
            }
        }
        // With every process gone the containers' roots can be unmounted, and then the data disk: an ext4
        // file system that is unmounted is marked clean, and the next mount has no journal to replay.
        wait(Duration::from_secs(2));
        // Their cgroups go too: in the VM they would go with it, but on a host they are the host's, and a
        // container still running when the engine stops would leave its own (and any it made under it) behind.
        if let Ok(entries) = fs::read_dir(&self.layout.cgroups) {
            for entry in entries
                .flatten()
                .filter(|e| e.path().join("cgroup.procs").exists())
            {
                let _ = cgroupfs::remove(&entry.path(), &mut pause);
            }
        }
        self.net.shutdown();
        rootfs::wait_released(None);
        for container in fs::read_dir(self.layout.state.join("c"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Some(id) = container.file_name().to_str() {
                let _ = rootfs::take_down(&self.layout, id);
            }
        }
        // The layer mounts kept for the next container of an image go too (on a host; none in the VM).
        crate::linux::layers::release_all();
        // In a VM the power goes next: everything written is put on the disks first. On a Linux host nothing goes
        // off (an agent stops each time the engine idles), and the host's own writeback keeps what containers
        // wrote, as for any program that ends: a `sync` there would wait for every other program's writes too.
        if !crate::linux::on_host() {
            rustix::fs::sync();
        }
        Ok(())
    }
}
