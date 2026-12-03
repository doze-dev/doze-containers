//! The real [`Runtime`]: each call of the protocol as system calls.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::sync::mpsc::Sender;
use std::sync::{Arc, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use doze_containers_proto::guest::{Answer, ContainerStats, LayerSource, VolumeListing};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::RunPlan;
use doze_runspec::net::Namespace;
use rustix::time::{ClockId, Timespec, clock_settime};

use crate::cgroupfs;
use crate::ids::Layout;
use crate::linux::net::{Dials, Net};
use crate::linux::stream::{Registry, Stream};
use crate::linux::volume::Volumes;
use crate::linux::{host, rootfs, uplink};
use crate::plan::{ChildConfig, Target};
use crate::runtime::{NetCall, Runtime};
use crate::steps::steps;
use crate::sys::{self};

/// The namespaces of a new container. Its network namespace has only loopback in this version.
const NAMESPACES: u64 = sys::CLONE_NEWNS
    | sys::CLONE_NEWPID
    | sys::CLONE_NEWIPC
    | sys::CLONE_NEWUTS
    | sys::CLONE_NEWNET
    | sys::CLONE_NEWCGROUP;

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

    /// A process has been reaped: its output threads, to be joined before its exit is reported.
    /// Where a stream connection finds a connection dialled into a container.
    pub(crate) fn dials(&self) -> Dials {
        self.net.dials.clone()
    }

    /// Where a stream connection finds a connection a container made to the engine's socket.
    pub(crate) fn sockets(&self) -> crate::linux::hostsock::Sockets {
        self.host.sockets.clone()
    }

    pub(crate) fn ended(&mut self, pid: u32) -> Vec<JoinHandle<()>> {
        // What it deleted (or its container's `--rm`) is given back to the Mac once things settle.
        crate::linux::trim::kick();
        if let Some(container) = self.first.remove(&pid) {
            self.pids.remove(&container);
            self.net.ended(&container);
        }
        let stream = self
            .tickets
            .remove(&pid)
            .and_then(|ticket| self.streams.get(&ticket).cloned());
        stream.map(|stream| stream.reaped()).unwrap_or_default()
    }
}

mod launch;
mod ops;

use launch::{changed, device_filter};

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
        let held: Vec<Arc<Stream>> = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for stream in held.iter().filter(|stream| stream.container == container) {
            stream.forget();
        }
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
        // What this version cannot do is refused here, by name, before anything is made.
        steps(plan)?;
        crate::linux::trace::begin();
        let cgroup = self.layout.cgroup(container);
        cgroupfs::create(&cgroup, &plan.cgroup.files, &mut pause)?;
        crate::linux::trace::stage("cgroup");
        // The device rules go on before anything is in the cgroup: no process of the container ever runs
        // without them. A plan with no rules (a privileged container) gets no filter.
        if !plan.devices.is_empty() {
            device_filter(&cgroup, &plan.devices).inspect_err(|_| {
                let _ = cgroupfs::remove(&cgroup, &mut pause);
            })?;
        }
        crate::linux::trace::stage("device filter");
        let etc = self.write_etc(container, plan)?;
        crate::linux::trace::stage("etc files");
        let root = self.layout.root(container).display().to_string();
        let agent = self.exe.to_string_lossy().into_owned();
        let mut plan = plan.clone();
        plan.mounts.rootfs_read_only |= self.read_only.contains(container);
        self.volumes_of(container, &plan)?;
        self.archive.started(container, &plan);
        crate::linux::trace::stage("volumes");
        let volumes = self
            .layout
            .volumes()
            .map(|dir| dir.display().to_string())
            .unwrap_or_default();
        // Whose network: its own (made here, as the plan says), the agent's, or another container's.
        let space = plan
            .net
            .as_ref()
            .map(|net| net.namespace.clone())
            .unwrap_or_default();
        let (namespaces, join_net) = match &space {
            Namespace::Private => (NAMESPACES, None),
            Namespace::Host => (NAMESPACES & !sys::CLONE_NEWNET, None),
            Namespace::Container(other) => match self.pids.get(other) {
                Some(pid) => (NAMESPACES & !sys::CLONE_NEWNET, Some(*pid)),
                None => {
                    let _ = cgroupfs::remove(&cgroup, &mut pause);
                    let text = format!("cannot join network of a non running container: {other}");
                    return Err(Fault::new(ErrorCode::Conflict, text).with_exit_code(125));
                }
            },
        };
        let etc = etc_in(&self.layout, &space, etc);
        let net = plan.net.clone().filter(|_| space == Namespace::Private);
        let target = Target::Root {
            root,
            etc,
            agent,
            volumes,
        };
        let config = self.host.config(container, target, plan, join_net);
        let pid = self
            .launch(
                namespaces,
                &cgroup,
                &config,
                (container, &stdio.0),
                net.as_ref(),
            )
            .inspect_err(|_| {
                let _ = cgroupfs::remove(&cgroup, &mut pause);
            })?;
        self.first.insert(pid, container.to_owned());
        self.pids.insert(container.to_owned(), pid);
        crate::linux::trace::done("start");
        Ok(pid)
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
        sys::kill(pid, signal)
            .map_err(|e| Fault::new(ErrorCode::Invalid, format!("sending signal {signal}: {e}")))
    }

    fn signal_all(&mut self, container: &str, signal: i32) -> Result<(), Fault> {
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
        cgroupfs::stats(&self.layout.cgroup(container), container)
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

    fn shutdown(&mut self) -> Result<(), Fault> {
        if let Ok(entries) = fs::read_dir(&self.layout.cgroups) {
            for entry in entries.flatten().filter(|e| e.path().is_dir()) {
                let _ = cgroupfs::kill_all(&entry.path());
            }
        }
        // With every process gone the containers' roots can be unmounted, and then the data disk: an ext4
        // file system that is unmounted is marked clean, and the next mount has no journal to replay.
        let populated = || {
            fs::read_to_string(self.layout.cgroups.join("cgroup.events"))
                .is_ok_and(|events| cgroupfs::keyed(&events, "populated") == Some(1))
        };
        for _ in 0..4000 {
            if !populated() {
                break;
            }
            pause();
        }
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

/// A container in another's network has that container's `/etc/hosts`, `hostname` and `resolv.conf`: the very files,
/// so that what changes for the one changes for the other.
fn etc_in(layout: &Layout, space: &Namespace, own: String) -> String {
    match space {
        Namespace::Container(other) => layout.container(other).join("etc").display().to_string(),
        _ => own,
    }
}
