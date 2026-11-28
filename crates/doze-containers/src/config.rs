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
    /// The guest's memory in MiB.
    pub memory_mb: u32,
    /// The guest's CPUs.
    pub cpus: u32,
    /// How long an idle VM stays up, in milliseconds (PLAN 4.2: 30 minutes).
    pub warm_ms: u64,
    /// How long the daemon stays with no client, no running container and no pull before it exits.
    pub idle_exit_ms: Option<u64>,
    /// Whether the VM gets a network device.
    pub net: bool,
    /// The most bytes of log kept per container, over its two segments.
    pub log_bytes: u64,
}

impl Config {
    /// The defaults over three directories.
    #[must_use]
    pub fn new(data: &Path, run: &Path, assets: &Path) -> Self {
        Self {
            data: data.to_owned(),
            run: run.to_owned(),
            assets: assets.to_owned(),
            memory_mb: 2048,
            cpus: 4,
            warm_ms: 30 * 60 * 1000,
            idle_exit_ms: Some(30_000),
            net: true,
            log_bytes: 512 << 20,
        }
    }

    /// The control protocol's socket.
    #[must_use]
    pub fn control_socket(&self) -> PathBuf {
        self.run.join("engine.sock")
    }

    /// The Docker Engine API's socket.
    #[must_use]
    pub fn docker_socket(&self) -> PathBuf {
        self.run.join("docker.sock")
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
