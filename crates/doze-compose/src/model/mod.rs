//! The typed model of a Compose project.

mod build;
mod deploy;
mod service;

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

pub use build::{Build, BuildSecret};
pub use deploy::{Deploy, DeviceCount, DeviceRequest, ResourceSpec, Resources, RestartPolicy};
pub use service::{
    Condition, Dependency, Develop, Device, EnvFile, ExtraHost, FileReference, Healthcheck,
    Logging, Service, ServiceNetwork, Ulimit, WatchRule,
};

/// A whole project: what the files say once merged, interpolated and normalised.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Project {
    /// The project name, already normalised. It prefixes the names of containers, networks and volumes.
    pub name: String,
    /// The project directory relative paths were resolved against.
    pub directory: String,
    /// The services that are on, by name.
    pub services: BTreeMap<String, Service>,
    /// Services that are off because none of their profiles is active.
    pub disabled_services: BTreeMap<String, Service>,
    /// Networks, by the key the file gives them. `default` is added when a service needs it.
    pub networks: BTreeMap<String, Network>,
    /// Named volumes, by key.
    pub volumes: BTreeMap<String, Volume>,
    /// Configs, by key.
    pub configs: BTreeMap<String, FileObject>,
    /// Secrets, by key.
    pub secrets: BTreeMap<String, FileObject>,
    /// Top-level `models`, by key, kept as written.
    pub models: BTreeMap<String, Value>,
    /// The profiles that were asked for.
    pub profiles: Vec<String>,
    /// Top-level `x-` fields, kept as they were written.
    pub extensions: BTreeMap<String, Value>,
}

/// A top-level network.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Network {
    /// The name on the engine: the file's `name`, the key for an external network, else `<project>_<key>`.
    pub name: String,
    /// The driver (`bridge` when the engine is left to choose).
    pub driver: Option<String>,
    /// Options for the driver.
    pub driver_opts: BTreeMap<String, String>,
    /// The network exists already and Compose must not create or remove it.
    pub external: bool,
    /// No route to the outside.
    pub internal: bool,
    /// Containers outside the project may attach.
    pub attachable: bool,
    /// Whether IPv6 is on, when the file says.
    pub enable_ipv6: Option<bool>,
    /// Whether IPv4 is on, when the file says.
    pub enable_ipv4: Option<bool>,
    /// Address management.
    pub ipam: Option<Ipam>,
    /// Labels.
    pub labels: BTreeMap<String, String>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// Address management of a network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Ipam {
    /// The IPAM driver.
    pub driver: Option<String>,
    /// The address pools.
    pub config: Vec<IpamPool>,
    /// Driver options.
    pub options: BTreeMap<String, String>,
}

/// One address pool of a network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IpamPool {
    /// The subnet in CIDR form.
    pub subnet: Option<String>,
    /// The range containers get addresses from.
    pub ip_range: Option<String>,
    /// The gateway address.
    pub gateway: Option<String>,
    /// Addresses the driver must keep, by host name.
    pub aux_addresses: BTreeMap<String, String>,
}

/// A top-level named volume.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Volume {
    /// The name on the engine: the file's `name`, the key for an external volume, else `<project>_<key>`.
    pub name: String,
    /// The driver.
    pub driver: Option<String>,
    /// Options for the driver.
    pub driver_opts: BTreeMap<String, String>,
    /// The volume exists already and Compose must not create or remove it.
    pub external: bool,
    /// Labels.
    pub labels: BTreeMap<String, String>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// A top-level config or secret: a small file given to containers.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FileObject {
    /// The name on the engine: the file's `name`, the key when external, else `<project>_<key>`.
    pub name: String,
    /// A host file holding the content, made absolute.
    pub file: Option<String>,
    /// The name of a variable of the project environment holding the content.
    pub environment: Option<String>,
    /// The content itself, written in the Compose file.
    pub content: Option<String>,
    /// It exists already on the engine.
    pub external: bool,
    /// Labels.
    pub labels: BTreeMap<String, String>,
    /// The secret driver, for engines that have them.
    pub driver: Option<String>,
    /// Options for the driver.
    pub driver_opts: BTreeMap<String, String>,
    /// The templating driver.
    pub template_driver: Option<String>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}
