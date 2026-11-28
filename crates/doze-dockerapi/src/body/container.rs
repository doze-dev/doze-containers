//! Container create, update, wait and the small answers around them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::host_config::{HostConfig, RestartPolicy};
use super::{Empty, StrSlice, null_default};

wire! {
    /// A healthcheck. Durations are nanoseconds; zero means "inherit from the image".
    pub struct HealthConfig {
        /// `[]` inherits, `["NONE"]` disables, `["CMD", args...]` runs a command, `["CMD-SHELL", cmd]` runs a shell line.
        pub test: Vec<String>,
        /// Time between checks.
        pub interval: i64,
        /// Time after which a check counts as failed.
        pub timeout: i64,
        /// Time after start during which failures do not count.
        pub start_period: i64,
        /// Time between checks during the start period.
        pub start_interval: i64,
        /// Failures in a row that make the container `unhealthy`.
        pub retries: i64,
    }
}

wire! {
    /// The portable half of a container's configuration: what an image can also say.
    pub struct ContainerConfig {
        /// The hostname inside the container.
        pub hostname: String,
        /// The domain name inside the container.
        pub domainname: String,
        /// `user`, `uid`, `user:group` or `uid:gid`.
        pub user: String,
        /// Attach the client to stdin.
        pub attach_stdin: bool,
        /// Attach the client to stdout.
        pub attach_stdout: bool,
        /// Attach the client to stderr.
        pub attach_stderr: bool,
        /// Ports the container listens on, as keys: `{"80/tcp": {}}`.
        pub exposed_ports: BTreeMap<String, Empty>,
        /// Give the process a terminal. Decides between raw and multiplexed streams.
        pub tty: bool,
        /// Keep stdin open.
        pub open_stdin: bool,
        /// Close stdin when the first attached client leaves.
        pub stdin_once: bool,
        /// `NAME=value` strings; a bare `NAME` removes the variable.
        pub env: Vec<String>,
        /// The command. `None` takes the image's.
        pub cmd: Option<StrSlice>,
        /// The healthcheck. `None` takes the image's.
        pub healthcheck: Option<HealthConfig>,
        /// Windows only: the command is already escaped.
        pub args_escaped: bool,
        /// The image, as the client named it.
        pub image: String,
        /// Paths that get an anonymous volume, as keys: `{"/data": {}}`.
        pub volumes: BTreeMap<String, Empty>,
        /// The working directory.
        pub working_dir: String,
        /// The entrypoint. `None` takes the image's; an empty list clears it.
        pub entrypoint: Option<StrSlice>,
        /// No networking at all.
        pub network_disabled: bool,
        /// `ONBUILD` instructions of the image.
        pub on_build: Vec<String>,
        /// Labels.
        pub labels: BTreeMap<String, String>,
        /// The signal `stop` sends first, as a name or number.
        pub stop_signal: String,
        /// Seconds `stop` waits before killing. `None` is the engine's 10.
        pub stop_timeout: Option<i64>,
        /// The shell for shell-form `RUN`, `CMD` and healthchecks.
        pub shell: Vec<String>,
    }
}

wire! {
    /// The IP addresses a container asks for on one network.
    pub struct EndpointIpamConfig {
        /// The IPv4 address.
        #[serde(rename = "IPv4Address")]
        pub ipv4_address: String,
        /// The IPv6 address.
        #[serde(rename = "IPv6Address")]
        pub ipv6_address: String,
        /// Link-local addresses.
        #[serde(rename = "LinkLocalIPs")]
        pub link_local_ips: Vec<String>,
    }
}

wire! {
    /// A container's attachment to one network: what it asks for on create, and what it got on inspect.
    pub struct EndpointSettings {
        /// Requested addresses.
        #[serde(rename = "IPAMConfig")]
        pub ipam_config: Option<EndpointIpamConfig>,
        /// Legacy links.
        pub links: Vec<String>,
        /// Extra DNS names on this network. Compose sets the service name here.
        pub aliases: Vec<String>,
        /// The MAC address.
        pub mac_address: String,
        /// Options for the network driver.
        pub driver_opts: BTreeMap<String, String>,
        /// Which network provides the default gateway when there are several; the highest wins.
        pub gw_priority: i64,
        /// The network's id.
        #[serde(rename = "NetworkID")]
        pub network_id: String,
        /// The endpoint's id.
        #[serde(rename = "EndpointID")]
        pub endpoint_id: String,
        /// The IPv4 gateway.
        pub gateway: String,
        /// The IPv4 address.
        #[serde(rename = "IPAddress")]
        pub ip_address: String,
        /// The IPv4 prefix length.
        #[serde(rename = "IPPrefixLen")]
        pub ip_prefix_len: i64,
        /// The IPv6 gateway.
        #[serde(rename = "IPv6Gateway")]
        pub ipv6_gateway: String,
        /// The IPv6 address.
        #[serde(rename = "GlobalIPv6Address")]
        pub global_ipv6_address: String,
        /// The IPv6 prefix length.
        #[serde(rename = "GlobalIPv6PrefixLen")]
        pub global_ipv6_prefix_len: i64,
        /// Every name the embedded DNS answers for this endpoint.
        #[serde(rename = "DNSNames")]
        pub dns_names: Vec<String>,
    }
}

wire! {
    /// The networks to attach a new container to, by network name or id.
    pub struct NetworkingConfig {
        /// One entry per network.
        pub endpoints_config: BTreeMap<String, EndpointSettings>,
    }
}

/// The body of `POST /containers/create`: the config's fields at the top level, with two objects beside them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerCreateRequest {
    /// `Image`, `Cmd`, `Env`, `Labels` and the rest, at the top level of the JSON.
    #[serde(flatten)]
    pub config: ContainerConfig,
    /// What depends on the host: mounts, ports, limits, privileges.
    #[serde(rename = "HostConfig", deserialize_with = "null_default")]
    pub host_config: HostConfig,
    /// The networks to attach to.
    #[serde(rename = "NetworkingConfig", deserialize_with = "null_default")]
    pub networking_config: NetworkingConfig,
}

wire! {
    /// The answer to a create: 201.
    pub struct ContainerCreateResponse {
        /// The new container's 64-hex-digit id.
        pub id: String,
        /// Things the client should tell the user. Always a list.
        pub warnings: Vec<String>,
    }
}

wire! {
    /// An answer that is only an id: exec create, commit.
    pub struct IdResponse {
        /// The id.
        pub id: String,
    }
}

wire! {
    /// The body of `POST /containers/{id}/update`: limits and the restart policy, each optional.
    pub struct ContainerUpdateRequest {
        /// Relative CPU weight.
        pub cpu_shares: i64,
        /// Memory limit in bytes.
        pub memory: i64,
        /// CPU limit in thousand-millionths of a CPU.
        pub nano_cpus: i64,
        /// CFS period in microseconds.
        pub cpu_period: i64,
        /// CFS quota in microseconds.
        pub cpu_quota: i64,
        /// CPUs the container may use, `0-3` or `0,1`.
        pub cpuset_cpus: String,
        /// Memory nodes the container may use.
        pub cpuset_mems: String,
        /// Soft memory limit in bytes.
        pub memory_reservation: i64,
        /// Memory plus swap in bytes; `-1` is unlimited swap.
        pub memory_swap: i64,
        /// Process limit; `0` or `-1` is unlimited.
        pub pids_limit: Option<i64>,
        /// Block IO weight, 10 to 1000.
        pub blkio_weight: i64,
        /// The new restart policy. `None` keeps the old one.
        pub restart_policy: Option<RestartPolicy>,
    }
}

wire! {
    /// The answer to an update.
    pub struct ContainerUpdateResponse {
        /// Things the client should tell the user. Always a list.
        pub warnings: Vec<String>,
    }
}

wire! {
    /// Why a wait could not report an exit.
    pub struct WaitExitError {
        /// The words.
        pub message: String,
    }
}

wire! {
    /// The answer to `POST /containers/{id}/wait`, sent when the condition holds.
    pub struct ContainerWaitResponse {
        /// The exit code.
        pub status_code: i64,
        /// Set when waiting itself failed.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub error: Option<WaitExitError>,
    }
}

wire! {
    /// The answer to `GET /containers/{id}/top`.
    pub struct TopResponse {
        /// The column names of `ps`.
        pub titles: Vec<String>,
        /// One list of column values per process.
        pub processes: Vec<Vec<String>>,
    }
}

wire! {
    /// One line of `GET /containers/{id}/changes`.
    pub struct FilesystemChange {
        /// The path inside the container.
        pub path: String,
        /// 0 modified, 1 added, 2 deleted.
        pub kind: u8,
    }
}
