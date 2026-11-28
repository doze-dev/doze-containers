use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::build::Build;
use super::deploy::Deploy;
use crate::period::Period;
use crate::ports::Port;
use crate::units::ByteSize;
use crate::volumes::Mount;

/// One service: a container definition and how many of it to run.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Service {
    /// The key of the service in `services`.
    pub name: String,
    /// The image to run, as written.
    pub image: Option<String>,
    /// How to build the image.
    pub build: Option<Build>,
    /// The command, as words. Empty is the same as absent to the engine: the image's own command runs,
    /// unless the service sets an `entrypoint`, which leaves no command at all.
    pub command: Option<Vec<String>>,
    /// The entry point, as words. `Some` and empty clears the image's entry point (its command stays).
    pub entrypoint: Option<Vec<String>>,
    /// Variables from `environment`. `None` means "pass the project environment's value through, if it has one".
    pub environment: BTreeMap<String, Option<String>>,
    /// Files of variables, in order; later files win, and `environment` wins over all of them.
    pub env_file: Vec<EnvFile>,
    /// Published ports.
    pub ports: Vec<Port>,
    /// Ports exposed to other containers only: `80`, `8000-8010`, `53/udp`.
    pub expose: Vec<String>,
    /// Mounts.
    pub volumes: Vec<Mount>,
    /// Paths to mount as tmpfs, with options after a colon if any.
    pub tmpfs: Vec<String>,
    /// Services this one waits for, including those implied by `links`, `network_mode: service:x` and so on.
    /// One that is not `required` may name a service that is off.
    pub depends_on: BTreeMap<String, Dependency>,
    /// The health check.
    pub healthcheck: Option<Healthcheck>,
    /// `no`, `always`, `on-failure[:n]` or `unless-stopped`.
    pub restart: Option<String>,
    /// Replicas, resources and restart policy.
    pub deploy: Option<Deploy>,
    /// The profiles this service belongs to. With none it is always on.
    pub profiles: Vec<String>,
    /// The networks it joins, by top-level key. `default` when the file names none and sets no `network_mode`.
    pub networks: BTreeMap<String, ServiceNetwork>,
    /// `host`, `none`, `service:name`, `container:name`, or a network name.
    pub network_mode: Option<String>,
    /// The host name inside the container.
    pub hostname: Option<String>,
    /// The NIS domain name.
    pub domainname: Option<String>,
    /// A fixed container name. Such a service cannot be scaled past one.
    pub container_name: Option<String>,
    /// Container labels.
    pub labels: BTreeMap<String, String>,
    /// Files of labels, made absolute. What they hold is already in `labels` after a load (under the labels
    /// the Compose file writes out).
    pub label_file: Vec<String>,
    /// Container annotations.
    pub annotations: BTreeMap<String, String>,
    /// The user to run as.
    pub user: Option<String>,
    /// The working directory.
    pub working_dir: Option<String>,
    /// The signal that stops the container.
    pub stop_signal: Option<String>,
    /// How long to wait after the stop signal before killing.
    pub stop_grace_period: Option<Period>,
    /// Run an init process as PID 1.
    pub init: Option<bool>,
    /// Give the container every privilege.
    pub privileged: Option<bool>,
    /// Make the root file system read-only.
    pub read_only: Option<bool>,
    /// Keep standard input open.
    pub stdin_open: Option<bool>,
    /// Allocate a terminal.
    pub tty: Option<bool>,
    /// Capabilities to add.
    pub cap_add: Vec<String>,
    /// Capabilities to drop.
    pub cap_drop: Vec<String>,
    /// Security options (`seccomp=unconfined`, `no-new-privileges:true`, ...).
    pub security_opt: Vec<String>,
    /// Kernel parameters.
    pub sysctls: BTreeMap<String, String>,
    /// Resource limits of the process.
    pub ulimits: BTreeMap<String, Ulimit>,
    /// Extra entries for `/etc/hosts`. `host-gateway` stands for the host.
    pub extra_hosts: Vec<ExtraHost>,
    /// DNS servers.
    pub dns: Vec<String>,
    /// DNS search domains.
    pub dns_search: Vec<String>,
    /// DNS options.
    pub dns_opt: Vec<String>,
    /// Secrets given to the container.
    pub secrets: Vec<FileReference>,
    /// Configs given to the container.
    pub configs: Vec<FileReference>,
    /// The logging driver and its options.
    pub logging: Option<Logging>,
    /// The platform to run, as `os/arch[/variant]`.
    pub platform: Option<String>,
    /// `always`, `never`, `missing`, `build`, `daily`, `weekly` or `every_<duration>`. `if_not_present` is `missing`.
    pub pull_policy: Option<String>,
    /// How many containers to run (the older spelling of `deploy.replicas`).
    pub scale: Option<u64>,
    /// The size of `/dev/shm`.
    pub shm_size: Option<ByteSize>,
    /// The memory limit.
    pub mem_limit: Option<ByteSize>,
    /// The memory reservation.
    pub mem_reservation: Option<ByteSize>,
    /// Memory plus swap; `-1` is unlimited swap.
    pub memswap_limit: Option<ByteSize>,
    /// The CPU limit, as a fraction of CPUs.
    pub cpus: Option<f64>,
    /// How readily the kernel kills the container when memory runs out, from -1000 to 1000.
    pub oom_score_adj: Option<i64>,
    /// The PID namespace: `host`, `service:name`, ...
    pub pid: Option<String>,
    /// The IPC namespace: `host`, `shareable`, `service:name`, ...
    pub ipc: Option<String>,
    /// Host devices.
    pub devices: Vec<Device>,
    /// Links to other services, as `service` or `service:alias`.
    pub links: Vec<String>,
    /// Mount the volumes of other services or containers.
    pub volumes_from: Vec<String>,
    /// The `develop` section.
    pub develop: Option<Develop>,
    /// Service keys the specification has that this model keeps without a type (`cgroup_parent`, `runtime`,
    /// `gpus`, ...), as they were written. Their shape is checked; what is inside them mostly is not.
    pub other: BTreeMap<String, Value>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// One entry of `env_file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvFile {
    /// The file, made absolute.
    pub path: String,
    /// Whether a missing file is an error. Yes unless the long form says otherwise.
    pub required: bool,
    /// The format, when the long form names one (`raw`).
    pub format: Option<String>,
}

/// When a dependency counts as ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// Its container has started.
    ServiceStarted,
    /// Its health check passes.
    ServiceHealthy,
    /// It ran and exited with status 0.
    ServiceCompletedSuccessfully,
}

/// One entry of `depends_on`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Dependency {
    /// When the dependency counts as ready.
    pub condition: Condition,
    /// Restart this service when the dependency is restarted or updated.
    pub restart: bool,
    /// Whether the dependency must exist and start. A dependency that is not required may be absent or off.
    pub required: bool,
}

/// A health check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Healthcheck {
    /// The test in list form: it starts with `NONE`, `CMD` or `CMD-SHELL`. A string in the file becomes
    /// `["CMD-SHELL", string]`. Empty when the file gives none (the image's test is kept).
    pub test: Vec<String>,
    /// The time between checks.
    pub interval: Option<Period>,
    /// How long one check may take.
    pub timeout: Option<Period>,
    /// How many failures in a row make the container unhealthy.
    pub retries: Option<u64>,
    /// The time the container has to start, during which failures do not count.
    pub start_period: Option<Period>,
    /// The time between checks during the start period.
    pub start_interval: Option<Period>,
    /// Turn the image's health check off.
    pub disable: bool,
}

/// How a service joins one network.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ServiceNetwork {
    /// Other names the service answers to on this network.
    pub aliases: Vec<String>,
    /// A fixed IPv4 address.
    pub ipv4_address: Option<String>,
    /// A fixed IPv6 address.
    pub ipv6_address: Option<String>,
    /// Link-local addresses.
    pub link_local_ips: Vec<String>,
    /// A fixed MAC address.
    pub mac_address: Option<String>,
    /// The order in which networks are connected; higher first.
    pub priority: Option<i64>,
    /// Which network provides the default gateway; higher wins.
    pub gw_priority: Option<i64>,
    /// The interface name inside the container.
    pub interface_name: Option<String>,
    /// Driver options for this endpoint.
    pub driver_opts: BTreeMap<String, String>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// A process resource limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Ulimit {
    /// The soft limit; `-1` is unlimited.
    pub soft: i64,
    /// The hard limit; `-1` is unlimited.
    pub hard: i64,
}

/// One extra `/etc/hosts` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtraHost {
    /// The host name.
    pub host: String,
    /// The address, without IPv6 brackets, or `host-gateway`.
    pub address: String,
}

/// A secret or config given to a service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FileReference {
    /// The key of the top-level secret or config.
    pub source: String,
    /// Where it appears in the container. For a secret from the short form this is `/run/secrets/<source>`;
    /// for a config, `None` means `/<source>`.
    pub target: Option<String>,
    /// The owner.
    pub uid: Option<String>,
    /// The group.
    pub gid: Option<String>,
    /// The permission bits, for example `0o440`.
    pub mode: Option<u32>,
}

/// The `logging` section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Logging {
    /// The logging driver.
    pub driver: Option<String>,
    /// Its options.
    pub options: BTreeMap<String, String>,
}

/// A host device given to a container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    /// The device on the host, or a CDI name such as `vendor.com/class=name`.
    pub source: String,
    /// The path in the container; the same as the source when the file gives none.
    pub target: String,
    /// `r`, `w`, `m` in any combination; `rwm` by default.
    pub permissions: String,
}

/// The `develop` section.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Develop {
    /// What to watch and what to do on a change.
    pub watch: Vec<WatchRule>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// One `develop.watch` rule.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct WatchRule {
    /// The host path to watch, made absolute.
    pub path: String,
    /// `rebuild`, `sync`, `restart`, `sync+restart` or `sync+exec`.
    pub action: String,
    /// Where changed files go in the container, for the sync actions.
    pub target: Option<String>,
    /// Patterns of paths to leave out.
    pub ignore: Vec<String>,
    /// Patterns of paths to take; everything when empty.
    pub include: Vec<String>,
    /// The command of `sync+exec`, kept as written.
    pub exec: Option<Value>,
    /// The first sync copies everything, not only what changed.
    pub initial_sync: Option<bool>,
}
