//! The list-shaped parts of a container's resource limits.

use std::collections::BTreeMap;

wire! {
    /// A resource limit of the process, `nofile` for example.
    pub struct Ulimit {
        /// The limit's name, without `RLIMIT_`.
        pub name: String,
        /// The hard limit.
        pub hard: i64,
        /// The soft limit.
        pub soft: i64,
    }
}

wire! {
    /// A host device made visible in the container.
    pub struct DeviceMapping {
        /// The device on the host.
        pub path_on_host: String,
        /// Where it appears in the container.
        pub path_in_container: String,
        /// `r`, `w`, `m` in any combination.
        pub cgroup_permissions: String,
    }
}

wire! {
    /// A request for devices from a driver: `--gpus`, and what buildx's container driver sends.
    pub struct DeviceRequest {
        /// The driver, `nvidia` for example; empty lets the engine choose by capability.
        pub driver: String,
        /// How many; `-1` is all.
        pub count: i64,
        /// Specific device ids.
        #[serde(rename = "DeviceIDs")]
        pub device_ids: Vec<String>,
        /// Lists of capabilities; a device must have all of one list.
        pub capabilities: Vec<Vec<String>>,
        /// Driver options.
        pub options: BTreeMap<String, String>,
    }
}

wire! {
    /// A block IO weight for one device.
    pub struct BlkioWeight {
        /// The device path.
        pub path: String,
        /// 10 to 1000.
        pub weight: i64,
    }
}

wire! {
    /// A block IO rate limit for one device.
    pub struct BlkioRate {
        /// The device path.
        pub path: String,
        /// Bytes or operations per second.
        pub rate: i64,
    }
}
