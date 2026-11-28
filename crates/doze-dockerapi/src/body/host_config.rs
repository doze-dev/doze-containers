//! The host-dependent half of a container's configuration.

use std::collections::BTreeMap;

use super::resources::{BlkioRate, BlkioWeight, DeviceMapping, DeviceRequest, Ulimit};

wire! {
    /// Where a published port lands on the host.
    pub struct PortBinding {
        /// The host address to listen on; empty is every address.
        pub host_ip: String,
        /// The host port, as text; empty lets the engine pick one.
        pub host_port: String,
    }
}

/// `{"80/tcp": [{"HostIp": "", "HostPort": "8080"}]}`. A `null` list is a port that is exposed and not published.
pub type PortMap = BTreeMap<String, Option<Vec<PortBinding>>>;

wire! {
    /// The log driver of a container.
    pub struct LogConfig {
        /// The driver: `json-file`, `local`, `none`.
        pub r#type: String,
        /// Driver options, `max-size` for example.
        pub config: BTreeMap<String, String>,
    }
}

wire! {
    /// What to do when the container exits. Check it with [`crate::parse::parse_restart_policy`].
    pub struct RestartPolicy {
        /// `no`, `always`, `unless-stopped`, `on-failure`, or empty for `no`.
        pub name: String,
        /// With `on-failure`, how many times to try.
        pub maximum_retry_count: i64,
    }
}

wire! {
    /// Options of a bind mount.
    pub struct BindOptions {
        /// `private`, `rprivate`, `shared`, `rshared`, `slave` or `rslave`.
        pub propagation: String,
        /// Do not bind submounts.
        pub non_recursive: bool,
        /// Create the source directory if it is missing, as `-v` does.
        pub create_mountpoint: bool,
        /// Make only the top mount read-only.
        pub read_only_non_recursive: bool,
        /// Fail if submounts cannot be made read-only.
        pub read_only_force_recursive: bool,
    }
}

wire! {
    /// A volume driver and its options.
    pub struct Driver {
        /// The driver's name.
        pub name: String,
        /// Its options.
        pub options: BTreeMap<String, String>,
    }
}

wire! {
    /// Options of a volume mount.
    pub struct VolumeOptions {
        /// Do not copy the image's content at the target into a new volume.
        pub no_copy: bool,
        /// Labels for a volume this mount creates.
        pub labels: BTreeMap<String, String>,
        /// Mount this path inside the volume, not its root.
        pub subpath: String,
        /// The driver for a volume this mount creates.
        pub driver_config: Option<Driver>,
    }
}

wire! {
    /// Options of a tmpfs mount.
    pub struct TmpfsOptions {
        /// The size limit in bytes; zero is unlimited.
        pub size_bytes: i64,
        /// The permission bits of the root, as a number (`0o1777` is 1023).
        pub mode: u32,
        /// Further mount options, each `[name]` or `[name, value]`.
        pub options: Vec<Vec<String>>,
    }
}

wire! {
    /// Options of an image mount.
    pub struct ImageMountOptions {
        /// Mount this path inside the image, not its root.
        pub subpath: String,
    }
}

wire! {
    /// One `--mount`. Check it with [`crate::parse::validate_mount`].
    pub struct Mount {
        /// `bind`, `volume`, `tmpfs`, `image`, `npipe` or `cluster`.
        pub r#type: String,
        /// A host path for a bind, a volume name (or nothing, for an anonymous one) for a volume, an image for an image.
        pub source: String,
        /// The path inside the container.
        pub target: String,
        /// Mount read-only.
        pub read_only: bool,
        /// `default`, `consistent`, `cached` or `delegated`; a hint from Docker Desktop for Mac.
        pub consistency: String,
        /// Bind options.
        pub bind_options: Option<BindOptions>,
        /// Volume options.
        pub volume_options: Option<VolumeOptions>,
        /// Tmpfs options.
        pub tmpfs_options: Option<TmpfsOptions>,
        /// Image options.
        pub image_options: Option<ImageMountOptions>,
    }
}

wire! {
    /// Everything about a container that depends on the host it runs on.
    pub struct HostConfig {
        /// `-v` strings: `/host:/ctr:ro`, `name:/ctr`. Read them with [`crate::parse::parse_bind`].
        pub binds: Vec<String>,
        /// A file the CLI wrote the container id to.
        #[serde(rename = "ContainerIDFile")]
        pub container_id_file: String,
        /// The log driver.
        pub log_config: LogConfig,
        /// `bridge`, `host`, `none`, `container:<id>`, or a network's name. The CLI sends `bridge` (older: `default`).
        pub network_mode: String,
        /// Published ports. Read them with [`crate::parse::parse_port_bindings`].
        pub port_bindings: PortMap,
        /// What to do when the container exits.
        pub restart_policy: RestartPolicy,
        /// Remove the container when it exits (`--rm`).
        pub auto_remove: bool,
        /// The driver for volumes this container creates.
        pub volume_driver: String,
        /// Containers to take volumes from, `name[:ro|rw]`.
        pub volumes_from: Vec<String>,
        /// The client's terminal, `[rows, columns]`.
        pub console_size: [u32; 2],
        /// Annotations passed to the runtime.
        pub annotations: BTreeMap<String, String>,
        /// Capabilities to add, with or without `CAP_`; `ALL` is all.
        pub cap_add: Vec<String>,
        /// Capabilities to drop.
        pub cap_drop: Vec<String>,
        /// `private` or `host`.
        pub cgroupns_mode: String,
        /// DNS servers.
        pub dns: Vec<String>,
        /// DNS options.
        pub dns_options: Vec<String>,
        /// DNS search domains.
        pub dns_search: Vec<String>,
        /// `host:ip` lines for `/etc/hosts`; the ip may be the word `host-gateway`.
        pub extra_hosts: Vec<String>,
        /// Extra groups for the process.
        pub group_add: Vec<String>,
        /// `none`, `private`, `shareable`, `host` or `container:<id>`.
        pub ipc_mode: String,
        /// A cgroup to use.
        pub cgroup: String,
        /// Legacy links, `name:alias`.
        pub links: Vec<String>,
        /// The OOM killer's preference for this container, -1000 to 1000.
        pub oom_score_adj: i64,
        /// `host` or `container:<id>`.
        pub pid_mode: String,
        /// Every capability, every device, no confinement.
        pub privileged: bool,
        /// Publish every exposed port to a host port the engine picks (`-P`).
        pub publish_all_ports: bool,
        /// Mount the root file system read-only.
        pub readonly_rootfs: bool,
        /// `no-new-privileges`, `seccomp=unconfined`, `apparmor=...`, `label=...`.
        pub security_opt: Vec<String>,
        /// Storage driver options, `size` for example.
        pub storage_opt: BTreeMap<String, String>,
        /// Tmpfs mounts: path to options (`rw,noexec,size=64m`).
        pub tmpfs: BTreeMap<String, String>,
        /// `host` to share the host's hostname namespace.
        #[serde(rename = "UTSMode")]
        pub uts_mode: String,
        /// `host` to turn user-namespace remapping off for this container.
        pub userns_mode: String,
        /// The size of `/dev/shm` in bytes; zero is the engine's 64 MiB.
        pub shm_size: i64,
        /// Kernel parameters to set in the container's namespaces.
        pub sysctls: BTreeMap<String, String>,
        /// The OCI runtime to use.
        pub runtime: String,
        /// Windows only.
        pub isolation: String,
        /// Paths to hide. `None` is the engine's default list.
        pub masked_paths: Option<Vec<String>>,
        /// Paths to make read-only. `None` is the engine's default list.
        pub readonly_paths: Option<Vec<String>>,
        /// `--mount` mounts.
        pub mounts: Vec<crate::body::Mount>,
        /// Run an init as PID 1 that forwards signals and reaps children. `None` is the engine's default.
        pub init: Option<bool>,
        /// Relative CPU weight.
        pub cpu_shares: i64,
        /// Memory limit in bytes; zero is none.
        pub memory: i64,
        /// CPU limit in thousand-millionths of a CPU (`--cpus 1.5` is 1500000000).
        pub nano_cpus: i64,
        /// The parent cgroup. buildx's container driver sets it.
        pub cgroup_parent: String,
        /// Block IO weight, 10 to 1000.
        pub blkio_weight: i64,
        /// Block IO weight per device.
        pub blkio_weight_device: Vec<BlkioWeight>,
        /// Read limit per device, bytes a second.
        pub blkio_device_read_bps: Vec<BlkioRate>,
        /// Write limit per device, bytes a second.
        pub blkio_device_write_bps: Vec<BlkioRate>,
        /// Read limit per device, operations a second.
        #[serde(rename = "BlkioDeviceReadIOps")]
        pub blkio_device_read_iops: Vec<BlkioRate>,
        /// Write limit per device, operations a second.
        #[serde(rename = "BlkioDeviceWriteIOps")]
        pub blkio_device_write_iops: Vec<BlkioRate>,
        /// CFS period in microseconds.
        pub cpu_period: i64,
        /// CFS quota in microseconds.
        pub cpu_quota: i64,
        /// Real-time period in microseconds.
        pub cpu_realtime_period: i64,
        /// Real-time runtime in microseconds.
        pub cpu_realtime_runtime: i64,
        /// CPUs the container may use, `0-3` or `0,1`.
        pub cpuset_cpus: String,
        /// Memory nodes the container may use.
        pub cpuset_mems: String,
        /// Host devices to make visible.
        pub devices: Vec<DeviceMapping>,
        /// Device cgroup rules, `c 42:* rmw`.
        pub device_cgroup_rules: Vec<String>,
        /// Devices asked of a driver (`--gpus`).
        pub device_requests: Vec<DeviceRequest>,
        /// Soft memory limit in bytes.
        pub memory_reservation: i64,
        /// Memory plus swap in bytes; `-1` is unlimited swap.
        pub memory_swap: i64,
        /// 0 to 100; `None`, and the CLI's `-1`, leave the kernel's default.
        pub memory_swappiness: Option<i64>,
        /// Turn the OOM killer off for this container.
        pub oom_kill_disable: Option<bool>,
        /// Process limit; `0` or `-1` is unlimited.
        pub pids_limit: Option<i64>,
        /// Resource limits of the process.
        pub ulimits: Vec<Ulimit>,
    }
}
