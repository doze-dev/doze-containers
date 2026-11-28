//! What the engine says about a container: inspect and the list.

use std::collections::BTreeMap;

use super::container::{ContainerConfig, EndpointSettings};
use super::host_config::{HostConfig, PortMap};

wire! {
    /// One run of a healthcheck.
    pub struct HealthLogEntry {
        /// When it started, RFC 3339.
        pub start: String,
        /// When it ended, RFC 3339.
        pub end: String,
        /// Its exit code: 0 healthy, 1 unhealthy.
        pub exit_code: i64,
        /// What it printed.
        pub output: String,
    }
}

wire! {
    /// The health of a container that has a healthcheck.
    pub struct Health {
        /// `starting`, `healthy` or `unhealthy`. Compose's `up --wait` and `depends_on` read it.
        pub status: String,
        /// Failures in a row.
        pub failing_streak: i64,
        /// The last few runs.
        pub log: Vec<HealthLogEntry>,
    }
}

wire! {
    /// The state of a container.
    pub struct ContainerState {
        /// `created`, `running`, `paused`, `restarting`, `removing`, `exited` or `dead`.
        pub status: String,
        /// Whether the process runs (true while paused too).
        pub running: bool,
        /// Whether it is paused.
        pub paused: bool,
        /// Whether it is between restarts.
        pub restarting: bool,
        /// Whether the kernel killed it for memory.
        #[serde(rename = "OOMKilled")]
        pub oom_killed: bool,
        /// Whether it is in a state the engine could not clean up.
        pub dead: bool,
        /// The process id on the host; zero when not running.
        pub pid: i64,
        /// The last exit code.
        pub exit_code: i64,
        /// Why the last start failed.
        pub error: String,
        /// When it last started, RFC 3339; `0001-01-01T00:00:00Z` if never.
        pub started_at: String,
        /// When it last exited, RFC 3339; `0001-01-01T00:00:00Z` if never.
        pub finished_at: String,
        /// Present only when the container has a healthcheck.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub health: Option<Health>,
    }
}

wire! {
    /// The storage driver's view of a container or image.
    pub struct GraphDriver {
        /// The driver: `overlay2`, `overlayfs`.
        pub name: String,
        /// Driver-specific paths.
        pub data: BTreeMap<String, String>,
    }
}

wire! {
    /// A mount as it ended up in the container.
    pub struct MountPoint {
        /// `bind`, `volume` or `tmpfs`.
        pub r#type: String,
        /// The volume's name, for a volume.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub name: String,
        /// The path on the host.
        pub source: String,
        /// The path in the container.
        pub destination: String,
        /// The volume driver, for a volume.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub driver: String,
        /// The mode string of a `-v` (`ro,z`).
        pub mode: String,
        /// Whether it is writable.
        #[serde(rename = "RW")]
        pub rw: bool,
        /// The propagation mode.
        pub propagation: String,
    }
}

wire! {
    /// The networking of a container.
    pub struct NetworkSettings {
        /// The id of its network sandbox.
        #[serde(rename = "SandboxID")]
        pub sandbox_id: String,
        /// The path of its network namespace.
        pub sandbox_key: String,
        /// Its ports: published ones with their host bindings, exposed ones with `null`. Testcontainers reads this for the mapped port.
        pub ports: PortMap,
        /// Its attachment to each network, by network name.
        pub networks: BTreeMap<String, EndpointSettings>,
    }
}

wire! {
    /// The answer to `GET /containers/{id}/json`.
    pub struct ContainerInspect {
        /// The 64-hex-digit id.
        pub id: String,
        /// When it was created, RFC 3339 with nanoseconds.
        pub created: String,
        /// The program.
        pub path: String,
        /// Its arguments.
        pub args: Vec<String>,
        /// The state.
        pub state: ContainerState,
        /// The image's id, `sha256:...`.
        pub image: String,
        /// The host path of its `resolv.conf`.
        pub resolv_conf_path: String,
        /// The host path of its `hostname` file.
        pub hostname_path: String,
        /// The host path of its `hosts` file.
        pub hosts_path: String,
        /// The host path of its JSON log.
        pub log_path: String,
        /// The name, with a leading slash.
        pub name: String,
        /// How many times the restart policy restarted it.
        pub restart_count: i64,
        /// The storage driver.
        pub driver: String,
        /// The operating system, `linux`.
        pub platform: String,
        /// The SELinux mount label.
        pub mount_label: String,
        /// The SELinux process label.
        pub process_label: String,
        /// The AppArmor profile.
        pub app_armor_profile: String,
        /// The ids of its running execs; `null` when there are none.
        #[serde(rename = "ExecIDs")]
        pub exec_ids: Option<Vec<String>>,
        /// The host configuration it was created with.
        pub host_config: HostConfig,
        /// The storage driver's data.
        pub graph_driver: GraphDriver,
        /// Bytes written to its writable layer; only with `size=1`.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub size_rw: Option<i64>,
        /// Bytes of its whole file system; only with `size=1`.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub size_root_fs: Option<i64>,
        /// Its mounts.
        pub mounts: Vec<MountPoint>,
        /// The configuration it was created with, merged with the image's.
        pub config: ContainerConfig,
        /// Its networking.
        pub network_settings: NetworkSettings,
    }
}

wire! {
    /// A port in the container list.
    pub struct PortSummary {
        /// The host address, when published.
        #[serde(rename = "IP", skip_serializing_if = "String::is_empty")]
        pub ip: String,
        /// The port in the container.
        pub private_port: u16,
        /// The port on the host, when published.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub public_port: Option<u16>,
        /// `tcp`, `udp` or `sctp`.
        pub r#type: String,
    }
}

wire! {
    /// The little of the host configuration the list shows.
    pub struct SummaryHostConfig {
        /// The network mode.
        pub network_mode: String,
        /// Runtime annotations.
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        pub annotations: BTreeMap<String, String>,
    }
}

wire! {
    /// The little of the networking the list shows.
    pub struct SummaryNetworkSettings {
        /// The attachment to each network, by network name.
        pub networks: BTreeMap<String, EndpointSettings>,
    }
}

wire! {
    /// One item of `GET /containers/json`.
    pub struct ContainerSummary {
        /// The 64-hex-digit id.
        pub id: String,
        /// Its names, each with a leading slash.
        pub names: Vec<String>,
        /// The image as the creator named it.
        pub image: String,
        /// The image's id.
        #[serde(rename = "ImageID")]
        pub image_id: String,
        /// The command line, as one string.
        pub command: String,
        /// When it was created, unix seconds.
        pub created: i64,
        /// Its ports.
        pub ports: Vec<PortSummary>,
        /// Bytes written to its writable layer; only with `size=1`.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub size_rw: Option<i64>,
        /// Bytes of its whole file system; only with `size=1`.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub size_root_fs: Option<i64>,
        /// Its labels. Compose finds its containers by them.
        pub labels: BTreeMap<String, String>,
        /// `created`, `running`, `paused`, `restarting`, `removing`, `exited` or `dead`.
        pub state: String,
        /// The words of `docker ps`: `Up 5 minutes (healthy)`, `Exited (0) 2 hours ago`.
        pub status: String,
        /// A little of its host configuration.
        pub host_config: SummaryHostConfig,
        /// A little of its networking.
        pub network_settings: SummaryNetworkSettings,
        /// Its mounts.
        pub mounts: Vec<super::inspect::MountPoint>,
    }
}

wire! {
    /// The answer to `POST /containers/prune`.
    pub struct ContainerPruneResponse {
        /// The ids removed.
        pub containers_deleted: Vec<String>,
        /// Bytes freed.
        pub space_reclaimed: i64,
    }
}
