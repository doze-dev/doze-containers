//! The engine describing itself: `/_ping` headers, `/version`, `/info`, `/system/df`.

use std::collections::BTreeMap;

use serde_json::Value;

use super::image::ImageSummary;
use super::inspect::ContainerSummary;
use super::volume::Volume;
use crate::version::ApiVersion;

/// The headers of a `/_ping` answer. The CLI reads them before every command to pick the API version and the builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingHeaders {
    /// `Api-Version`: the newest version served.
    pub api_version: ApiVersion,
    /// `Builder-Version`: true is `2`, BuildKit; false is `1`, the legacy builder.
    pub buildkit: bool,
    /// `Docker-Experimental`.
    pub experimental: bool,
    /// `OSType`: `linux`.
    pub os_type: String,
    /// `Server`: `Docker/29.5.2 (linux)`.
    pub server: String,
    /// `Swarm`: `inactive` on an engine without swarm.
    pub swarm: String,
}

impl PingHeaders {
    /// The body of a `GET /_ping`. A `HEAD` has none.
    pub const BODY: &'static [u8] = b"OK";

    /// The headers of an engine that offers BuildKit, runs Linux and has no swarm.
    #[must_use]
    pub fn new(api_version: ApiVersion, server_version: &str) -> Self {
        Self {
            api_version,
            buildkit: true,
            experimental: false,
            os_type: "linux".to_owned(),
            server: format!("Docker/{server_version} (linux)"),
            swarm: "inactive".to_owned(),
        }
    }

    /// The header lines, names as Docker writes them. `head` says whether the request was a `HEAD`.
    #[must_use]
    pub fn to_pairs(&self, head: bool) -> Vec<(&'static str, String)> {
        vec![
            ("Api-Version", self.api_version.to_string()),
            (
                "Builder-Version",
                if self.buildkit { "2" } else { "1" }.to_owned(),
            ),
            (
                "Cache-Control",
                "no-cache, no-store, must-revalidate".to_owned(),
            ),
            ("Content-Length", if head { "0" } else { "2" }.to_owned()),
            ("Content-Type", "text/plain; charset=utf-8".to_owned()),
            ("Docker-Experimental", self.experimental.to_string()),
            ("Ostype", self.os_type.clone()),
            ("Pragma", "no-cache".to_owned()),
            ("Server", self.server.clone()),
            ("Swarm", self.swarm.clone()),
        ]
    }
}

wire! {
    /// The product name in `/version`.
    pub struct PlatformName {
        /// `Docker Engine - Community`, or this engine's own name.
        pub name: String,
    }
}

wire! {
    /// One component in `/version`.
    pub struct ComponentVersion {
        /// `Engine`, `containerd`, `runc`.
        pub name: String,
        /// Its version.
        pub version: String,
        /// More about it, as strings.
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        pub details: BTreeMap<String, String>,
    }
}

wire! {
    /// The answer to `GET /version`.
    pub struct Version {
        /// The product.
        pub platform: PlatformName,
        /// Its components.
        pub components: Vec<ComponentVersion>,
        /// The engine version. Clients compare it as a Docker version, so it should look like one.
        pub version: String,
        /// The newest API version served.
        pub api_version: String,
        /// The oldest API version served.
        #[serde(rename = "MinAPIVersion")]
        pub min_api_version: String,
        /// The source commit.
        pub git_commit: String,
        /// The Go version; Docker's is `go1.x`.
        pub go_version: String,
        /// `linux`.
        pub os: String,
        /// `arm64` or `amd64`.
        pub arch: String,
        /// The kernel version.
        pub kernel_version: String,
        /// Whether experimental features are on.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        pub experimental: bool,
        /// When the engine was built, RFC 3339.
        pub build_time: String,
    }
}

wire! {
    /// The plugins of each kind in `/info`.
    pub struct Plugins {
        /// Volume drivers: `local`.
        pub volume: Vec<String>,
        /// Network drivers: `bridge`, `host`, `null`.
        pub network: Vec<String>,
        /// Authorization plugins.
        pub authorization: Option<Vec<String>>,
        /// Log drivers.
        pub log: Vec<String>,
    }
}

wire! {
    /// The registries the engine knows, in `/info`.
    pub struct RegistryConfig {
        /// Per-registry settings, by host.
        pub index_configs: BTreeMap<String, Value>,
        /// Networks whose registries may be plain HTTP.
        #[serde(rename = "InsecureRegistryCIDRs")]
        pub insecure_registry_cidrs: Vec<String>,
        /// Docker Hub mirrors.
        pub mirrors: Option<Vec<String>>,
    }
}

wire! {
    /// An OCI runtime in `/info`.
    pub struct RuntimeInfo {
        /// The binary.
        #[serde(rename = "path", skip_serializing_if = "String::is_empty")]
        pub path: String,
    }
}

wire! {
    /// A commit id in `/info`.
    pub struct Commit {
        /// The commit.
        #[serde(rename = "ID")]
        pub id: String,
    }
}

wire! {
    /// The swarm state in `/info`. An engine without swarm says `inactive` and nothing else.
    pub struct SwarmInfo {
        /// This node's id.
        #[serde(rename = "NodeID")]
        pub node_id: String,
        /// This node's address.
        pub node_addr: String,
        /// `inactive`, `pending`, `active`, `error` or `locked`.
        pub local_node_state: String,
        /// Whether this node is a manager.
        pub control_available: bool,
        /// The error, in state `error`.
        pub error: String,
        /// The managers.
        pub remote_managers: Option<Vec<Value>>,
    }
}

wire! {
    /// The answer to `GET /info`.
    pub struct Info {
        /// A stable id of this engine.
        #[serde(rename = "ID")]
        pub id: String,
        /// How many containers there are.
        pub containers: i64,
        /// How many run.
        pub containers_running: i64,
        /// How many are paused.
        pub containers_paused: i64,
        /// How many are stopped.
        pub containers_stopped: i64,
        /// How many images there are.
        pub images: i64,
        /// The storage driver. buildx and Testcontainers print it.
        pub driver: String,
        /// Pairs describing the storage driver.
        pub driver_status: Vec<[String; 2]>,
        /// The plugins.
        pub plugins: Plugins,
        /// Whether memory limits work.
        pub memory_limit: bool,
        /// Whether swap limits work.
        pub swap_limit: bool,
        /// Whether CFS periods work.
        pub cpu_cfs_period: bool,
        /// Whether CFS quotas work.
        pub cpu_cfs_quota: bool,
        /// Whether CPU shares work.
        #[serde(rename = "CPUShares")]
        pub cpu_shares: bool,
        /// Whether cpusets work.
        #[serde(rename = "CPUSet")]
        pub cpu_set: bool,
        /// Whether process limits work.
        pub pids_limit: bool,
        /// Whether the host forwards IPv4.
        #[serde(rename = "IPv4Forwarding")]
        pub ipv4_forwarding: bool,
        /// Whether the engine logs at debug level.
        pub debug: bool,
        /// Open file descriptors of the engine; debug only.
        #[serde(rename = "NFd")]
        pub n_fd: i64,
        /// Whether the OOM killer can be turned off.
        pub oom_kill_disable: bool,
        /// Goroutines of the engine; debug only.
        #[serde(rename = "NGoroutines")]
        pub n_goroutines: i64,
        /// The engine's clock, RFC 3339 with nanoseconds.
        pub system_time: String,
        /// The default log driver.
        pub logging_driver: String,
        /// `cgroupfs`, `systemd` or `none`.
        pub cgroup_driver: String,
        /// `1` or `2`.
        pub cgroup_version: String,
        /// How many clients listen for events.
        #[serde(rename = "NEventsListener")]
        pub n_events_listener: i64,
        /// The kernel version.
        pub kernel_version: String,
        /// The operating system's name. Testcontainers prints it; tools look for `Docker Desktop` in it.
        pub operating_system: String,
        /// The operating system's version.
        #[serde(rename = "OSVersion")]
        pub os_version: String,
        /// `linux`.
        #[serde(rename = "OSType")]
        pub os_type: String,
        /// The CPU architecture as the kernel names it: `aarch64`, `x86_64`.
        pub architecture: String,
        /// The default registry's address, the key credentials for Docker Hub are stored under.
        pub index_server_address: String,
        /// The registries.
        pub registry_config: RegistryConfig,
        /// How many CPUs containers can use.
        #[serde(rename = "NCPU")]
        pub ncpu: i64,
        /// How much memory containers can use, in bytes. Testcontainers prints it.
        pub mem_total: i64,
        /// Swarm generic resources.
        pub generic_resources: Option<Vec<Value>>,
        /// Where the engine keeps its data.
        pub docker_root_dir: String,
        /// The engine's HTTP proxy.
        pub http_proxy: String,
        /// The engine's HTTPS proxy.
        pub https_proxy: String,
        /// Hosts the engine does not proxy.
        pub no_proxy: String,
        /// The engine host's name.
        pub name: String,
        /// The engine's labels.
        pub labels: Vec<String>,
        /// Whether experimental features are on.
        pub experimental_build: bool,
        /// The engine version. Testcontainers and Compose read it.
        pub server_version: String,
        /// The OCI runtimes, by name.
        pub runtimes: BTreeMap<String, RuntimeInfo>,
        /// The runtime containers get when they name none.
        pub default_runtime: String,
        /// The swarm state.
        pub swarm: SwarmInfo,
        /// Whether containers survive an engine restart.
        pub live_restore_enabled: bool,
        /// Windows only.
        pub isolation: String,
        /// The init binary of `Init: true`.
        pub init_binary: String,
        /// containerd's commit.
        pub containerd_commit: Commit,
        /// runc's commit.
        pub runc_commit: Commit,
        /// The init's commit.
        pub init_commit: Commit,
        /// `name=seccomp,profile=builtin`, `name=cgroupns`, `name=rootless`.
        pub security_options: Vec<String>,
        /// Directories searched for CDI device specs.
        #[serde(rename = "CDISpecDirs")]
        pub cdi_spec_dirs: Vec<String>,
        /// Things the client should tell the user. Always a list.
        pub warnings: Vec<String>,
    }
}

wire! {
    /// One build cache record in `/system/df`.
    pub struct BuildCacheRecord {
        /// The record's id.
        #[serde(rename = "ID")]
        pub id: String,
        /// The records it was built on.
        pub parents: Option<Vec<String>>,
        /// `regular`, `source.local`, `exec.cachemount`, `frontend`, `internal`.
        pub r#type: String,
        /// What made it.
        pub description: String,
        /// Whether a build uses it now.
        pub in_use: bool,
        /// Whether other records share its data.
        pub shared: bool,
        /// Bytes.
        pub size: i64,
        /// When it was made, RFC 3339.
        pub created_at: String,
        /// When it was last used, RFC 3339.
        pub last_used_at: Option<String>,
        /// How many times it was used.
        pub usage_count: i64,
    }
}

wire! {
    /// The answer to `GET /system/df`, in the shape of API versions before 1.52.
    pub struct DiskUsage {
        /// Bytes of all image layers.
        pub layers_size: i64,
        /// Every image.
        pub images: Vec<ImageSummary>,
        /// Every container, with sizes.
        pub containers: Vec<ContainerSummary>,
        /// Every volume, with `UsageData`.
        pub volumes: Vec<Volume>,
        /// The build cache.
        pub build_cache: Vec<BuildCacheRecord>,
    }
}
