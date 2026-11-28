use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::units::ByteSize;

/// The `deploy` section: replicas, resources and the restart policy.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Deploy {
    /// `replicated` or `global`.
    pub mode: Option<String>,
    /// How many containers to run.
    pub replicas: Option<u64>,
    /// Labels of the service (not of its containers).
    pub labels: BTreeMap<String, String>,
    /// Limits and reservations.
    pub resources: Option<Resources>,
    /// When and how to restart.
    pub restart_policy: Option<RestartPolicy>,
    /// Deploy keys the specification has that this model keeps without a type (`update_config`, `placement`, ...).
    pub other: BTreeMap<String, Value>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// Resource limits and reservations.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Resources {
    /// What a container may not exceed.
    pub limits: Option<ResourceSpec>,
    /// What a container is guaranteed.
    pub reservations: Option<ResourceSpec>,
}

/// One side of [`Resources`].
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResourceSpec {
    /// CPUs, as a fraction (`0.5`).
    pub cpus: Option<f64>,
    /// Memory.
    pub memory: Option<ByteSize>,
    /// The number of processes.
    pub pids: Option<i64>,
    /// Devices, such as GPUs. Only reservations have them.
    pub devices: Vec<DeviceRequest>,
    /// `generic_resources`, kept as written.
    pub generic_resources: Option<Value>,
}

/// A request for devices by capability, the way GPUs are asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DeviceRequest {
    /// What the devices must be able to do: `gpu`, `nvidia-compute`, ...
    pub capabilities: Vec<String>,
    /// The driver: `nvidia`, `cdi`, ...
    pub driver: Option<String>,
    /// How many devices.
    pub count: Option<DeviceCount>,
    /// Particular devices, by id. The specification does not allow both this and `count`.
    pub device_ids: Vec<String>,
    /// Driver options.
    pub options: BTreeMap<String, String>,
}

/// How many devices a [`DeviceRequest`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum DeviceCount {
    /// Every device there is.
    All,
    /// This many.
    Count(u64),
}

/// The `deploy.restart_policy` section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RestartPolicy {
    /// `none`, `on-failure` or `any`.
    pub condition: Option<String>,
    /// How long to wait between attempts.
    pub delay: Option<Duration>,
    /// How many attempts before giving up.
    pub max_attempts: Option<u64>,
    /// How long to wait before deciding a restart worked.
    pub window: Option<Duration>,
}
