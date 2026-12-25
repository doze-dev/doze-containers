//! Where the engine keeps things and how big its VM is.

use std::path::{Path, PathBuf};

/// The engine's settings. Everything has a default but the three directories.
#[derive(Debug, Clone)]
pub struct Config {
    /// Everything that must survive: the blob store, the converted layers, the state, the logs, the data disk.
    pub data: PathBuf,
    /// Sockets and locks: gone after a reboot. Short, because a Unix socket's path is at most 103 bytes on macOS.
    pub run: PathBuf,
    /// The VMM helper, the kernel, the agent's initramfs and the empty data disk to clone.
    pub assets: PathBuf,
    /// The VM's memory ceiling in MiB: the most all containers together may use (decision 0020). The daemon sets it
    /// from the Mac's memory ([`crate::vmsize::ceiling_mb`]) unless told.
    pub memory_mb: u32,
    /// What of it the VM's kernel starts with, in MiB; the agent adds the rest as containers need it. All of it when
    /// this is not under `memory_mb`.
    pub boot_memory_mb: u32,
    /// The guest's CPUs: the daemon gives it four fifths of the Mac's cores ([`crate::vmsize::auto_cpus`]) unless told.
    pub cpus: u32,
    /// What of them the VM's kernel brings up; the agent puts the rest online while containers wait for a CPU and
    /// takes them offline when nothing runs (decision 0020). All of them when this is not under `cpus`.
    pub boot_cpus: u32,
    /// The most the VM's data disk may grow to, in bytes (`--disk-max-gib`); `None`, as far as the Mac's free space
    /// allows (decision 0021). A disk already larger is not made smaller.
    pub disk_max_bytes: Option<u64>,
    /// How long an idle VM stays up, in milliseconds (PLAN 4.2: 30 minutes).
    pub warm_ms: u64,
    /// How long the daemon stays with no client, no running container and no pull before it exits.
    pub idle_exit_ms: Option<u64>,
    /// Whether the VM gets a network device.
    pub net: bool,
    /// The most bytes of log kept per container, over its two segments.
    pub log_bytes: u64,
    /// How long after its start a container that is not ready is left alone by its sleep rule whatever it does, in
    /// milliseconds ([`doze_containers_policy::SETTING_UP`]; a test's is shorter).
    pub setting_up_ms: u64,
    /// How often one that was not ready in time is looked at again: its probe, and whether it is at work.
    pub late_look_ms: u64,
    /// How long a wake may take before a browser's request to a published port is answered with the waking page
    /// (UX section 8: the "needs feedback" tier), in milliseconds.
    pub waking_page_ms: u64,
    /// How long the VM sits with nothing running before the memory its guest has freed is asked back (one
    /// balloon cycle: `spikes/e0-containers/engine/memory/REPORT.md`); `None` never asks.
    pub reclaim_idle_ms: Option<u64>,
    /// Whether published ports are carried over the VM's own address when it answers (the fast road), and not
    /// only through the agent's `dial`.
    pub relay_via_vm: bool,
    /// Blobs fetched at once by a pull (Docker: 3). Layers are converted in order as they become whole.
    pub pull_workers: usize,
    /// A pull's largest layer is converted while it downloads when it is at least this big (see
    /// `engine::convert::Streams`); `u64::MAX`, never.
    pub stream_min_bytes: u64,
    /// A push sends a blob larger than this in parts of this size (`PATCH`); `None` (the default), every blob
    /// in one `PUT`.
    pub push_chunk_bytes: Option<u64>,
    /// A request to the agent this often while the VM is up; `None`, none.
    pub heartbeat_ms: Option<u64>,
    /// Kiri's balloon instead of the idle reclaim: the guest keeps what it uses plus headroom, shrunk gradually.
    pub balloon_continuous: bool,
    /// How often the continuous balloon looks.
    pub balloon_tick_ms: u64,
    /// How often a VM with nothing running is looked at for memory a balloon cycle would give back (the guest's
    /// pages macOS has compressed: `engine/reclaim.rs`). Only while `reclaim_idle_ms` is set.
    pub reclaim_check_ms: u64,
    /// The VM is put to sleep once nothing has run in it for this long and it still holds this much more than a
    /// fresh VM would (`HEAVY_MB` in `engine/reclaim.rs`): the only way to give a Mac with
    /// free memory back the pages a heavy workload touched. Default 60 s, as Kiri sleeps any idle VM (owner's
    /// decision, 1 Dec: a light VM stays warm, a heavy one gives its memory back); `None` keeps the warm window as
    /// it is. The next start after such a sleep is a cold one.
    pub sleep_heavy_ms: Option<u64>,
    /// A Linux host, with no VM: the agent runs on the host's kernel (`hostagent`), and the engine names host
    /// paths, keeps its networks off the host's and Docker's, and carries published ports to the containers'
    /// addresses. The VM's memory measures (reclaim, the heavy-VM sleep) do not apply.
    pub hosted: bool,
    /// Folders of the host whose contents containers may bind, beside the built-in ones (`--share-root DIR`,
    /// any number of times; macOS). As the host resolves them. The rule is `engine/binds/rule.rs`.
    pub share_roots: Vec<PathBuf>,
    /// Folders of the engine's own beside `data` and `run` (its log's): never bound into a container.
    pub own_dirs: Vec<PathBuf>,
    /// The builder BuildKit builds run in: its image, how long it runs after a build, what it keeps of its cache.
    pub builder: crate::build::kit::Settings,
    /// Doze's home, whose `.doze` registry the engine claims its containers' names in (`<name>.containers.doze`,
    /// `engine/names.rs`); `None`: no names (Linux, a test, `--no-names`).
    pub names_home: Option<PathBuf>,
    /// The machine's memory in MiB, asked once when the daemon starts: the most a memory setting may be. 0: not
    /// known (no setting is refused for being over it).
    pub machine_memory_mb: u32,
    /// The machine's cores: the most a CPU setting may be.
    pub machine_cpus: u32,
    /// What the system says the proxy is, asked when the proxy setting is `system`: the daemon gives
    /// [`crate::proxy::system::system`]; an engine opened with nothing more is told of none.
    pub system_proxy: fn() -> Option<crate::proxy::InForce>,
    /// The machine's own IPv4 ranges, asked when a settings view is made (which of them the engine's address range
    /// overlaps): the daemon gives [`crate::settings::pool::machine`]; an engine opened with nothing more knows none.
    #[cfg(unix)]
    pub machine_routes: fn() -> Vec<crate::settings::pool::Route>,
}

impl Config {
    /// The VM's size as the engine chooses it for this machine (decision 0020), from `machine_memory_mb` and
    /// `machine_cpus`: most of the memory as the ceiling, four fifths of the cores. What a flag or a kept setting
    /// says comes after and wins. Not for a Linux host, where there is no VM to size.
    pub fn size_to_machine(&mut self) {
        if self.machine_memory_mb > 0 {
            self.memory_mb = crate::vmsize::ceiling_mb(u64::from(self.machine_memory_mb) << 20);
        }
        self.cpus = crate::vmsize::auto_cpus(self.machine_cpus);
    }

    /// The defaults over three directories.
    #[must_use]
    pub fn new(data: &Path, run: &Path, assets: &Path) -> Self {
        Self {
            data: data.to_owned(),
            run: run.to_owned(),
            assets: assets.to_owned(),
            memory_mb: 2048,
            boot_memory_mb: crate::vmsize::BOOT_MB,
            cpus: 4,
            boot_cpus: crate::vmsize::BOOT_CPUS,
            disk_max_bytes: None,
            warm_ms: 30 * 60 * 1000,
            idle_exit_ms: Some(30_000),
            net: true,
            log_bytes: 512 << 20,
            setting_up_ms: doze_containers_policy::SETTING_UP,
            late_look_ms: 30_000,
            waking_page_ms: 1000,
            reclaim_idle_ms: Some(10_000),
            relay_via_vm: true,
            pull_workers: 4,
            stream_min_bytes: 16 << 20,
            push_chunk_bytes: None,
            heartbeat_ms: None,
            balloon_continuous: false,
            balloon_tick_ms: 5000,
            reclaim_check_ms: 30_000,
            sleep_heavy_ms: Some(60_000),
            hosted: false,
            share_roots: Vec::new(),
            own_dirs: Vec::new(),
            builder: crate::build::kit::Settings::default(),
            names_home: None,
            machine_memory_mb: 0,
            machine_cpus: crate::vmsize::mac_cpus(),
            system_proxy: crate::proxy::system::none,
            #[cfg(unix)]
            machine_routes: Vec::new,
        }
    }

    /// The defaults of an engine on a Linux host (`hosted`): no VM memory to reclaim or put to sleep.
    #[must_use]
    pub fn hosted(data: &Path, run: &Path, assets: &Path) -> Self {
        Self {
            hosted: true,
            reclaim_idle_ms: None,
            sleep_heavy_ms: None,
            balloon_continuous: false,
            builder: crate::build::kit::Settings::for_host(true),
            ..Self::new(data, run, assets)
        }
    }

    /// The control protocol's socket.
    #[must_use]
    pub fn control_socket(&self) -> PathBuf {
        self.run.join(doze_containers_client::dirs::CONTROL_SOCKET)
    }

    /// The Docker Engine API's socket.
    #[must_use]
    pub fn docker_socket(&self) -> PathBuf {
        self.run.join(doze_containers_client::dirs::DOCKER_SOCKET)
    }

    /// The blob store.
    #[must_use]
    pub fn store(&self) -> PathBuf {
        self.data.join("store")
    }

    /// The converted layers: the directory the guest sees at `/layers`.
    #[must_use]
    pub fn layers(&self) -> PathBuf {
        self.data.join("layers")
    }

    /// The state documents.
    #[must_use]
    pub fn state(&self) -> PathBuf {
        self.data.join("state")
    }

    /// The containers' logs.
    #[must_use]
    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }

    /// The VM's data disk.
    #[must_use]
    pub fn data_disk(&self) -> PathBuf {
        self.data.join("vm").join("data.img")
    }
}
