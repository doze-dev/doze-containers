//! Networks: create, inspect, list, connect, disconnect, prune.

use std::collections::BTreeMap;

use super::container::EndpointSettings;

wire! {
    /// One address range of a network.
    pub struct IpamConfig {
        /// The subnet, `172.20.0.0/16`.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub subnet: String,
        /// The part of the subnet containers get addresses from.
        #[serde(rename = "IPRange", skip_serializing_if = "String::is_empty")]
        pub ip_range: String,
        /// The gateway.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub gateway: String,
        /// Addresses the driver must not hand out, by name.
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        pub auxiliary_addresses: BTreeMap<String, String>,
    }
}

wire! {
    /// The addressing of a network.
    pub struct Ipam {
        /// The address driver, `default`.
        pub driver: String,
        /// Its options.
        pub options: Option<BTreeMap<String, String>>,
        /// The ranges.
        pub config: Vec<IpamConfig>,
    }
}

wire! {
    /// The network a config-only network's settings come from.
    pub struct ConfigReference {
        /// Its name.
        pub network: String,
    }
}

wire! {
    /// The body of `POST /networks/create`.
    pub struct NetworkCreateRequest {
        /// The name. Compose sends `<project>_default`.
        pub name: String,
        /// The driver; `bridge` when empty.
        pub driver: String,
        /// `local`, `swarm` or `global`.
        pub scope: String,
        /// Whether to give IPv4 addresses. `None` is yes.
        #[serde(rename = "EnableIPv4")]
        pub enable_ipv4: Option<bool>,
        /// Whether to give IPv6 addresses.
        #[serde(rename = "EnableIPv6")]
        pub enable_ipv6: Option<bool>,
        /// The addressing. `None` lets the engine pick a subnet.
        #[serde(rename = "IPAM")]
        pub ipam: Option<Ipam>,
        /// No route to the outside.
        pub internal: bool,
        /// Swarm: standalone containers may attach.
        pub attachable: bool,
        /// Swarm: the routing-mesh network.
        pub ingress: bool,
        /// Holds settings for other networks and cannot be attached to.
        pub config_only: bool,
        /// Take the settings from this config-only network.
        pub config_from: Option<ConfigReference>,
        /// Driver options, `com.docker.network.bridge.name` for example.
        pub options: BTreeMap<String, String>,
        /// Labels.
        pub labels: BTreeMap<String, String>,
    }
}

wire! {
    /// The answer to a network create: 201.
    pub struct NetworkCreateResponse {
        /// The new network's id.
        pub id: String,
        /// Something the client should tell the user; usually empty.
        pub warning: String,
    }
}

wire! {
    /// A container on a network, in the network's inspect.
    pub struct NetworkContainer {
        /// The container's name.
        pub name: String,
        /// The endpoint's id.
        #[serde(rename = "EndpointID")]
        pub endpoint_id: String,
        /// The MAC address.
        pub mac_address: String,
        /// The IPv4 address with its prefix length.
        #[serde(rename = "IPv4Address")]
        pub ipv4_address: String,
        /// The IPv6 address with its prefix length.
        #[serde(rename = "IPv6Address")]
        pub ipv6_address: String,
    }
}

wire! {
    /// A network: the answer to `GET /networks/{id}` and an item of `GET /networks`.
    pub struct NetworkInspect {
        /// The name.
        pub name: String,
        /// The id.
        pub id: String,
        /// When it was created, RFC 3339.
        pub created: String,
        /// `local`.
        pub scope: String,
        /// The driver: `bridge`, `host`, `null`.
        pub driver: String,
        /// Whether it gives IPv4 addresses.
        #[serde(rename = "EnableIPv4")]
        pub enable_ipv4: bool,
        /// Whether it gives IPv6 addresses.
        #[serde(rename = "EnableIPv6")]
        pub enable_ipv6: bool,
        /// The addressing.
        #[serde(rename = "IPAM")]
        pub ipam: Ipam,
        /// No route to the outside.
        pub internal: bool,
        /// Swarm: standalone containers may attach.
        pub attachable: bool,
        /// Swarm: the routing-mesh network.
        pub ingress: bool,
        /// The config-only network its settings come from.
        pub config_from: ConfigReference,
        /// Whether it only holds settings.
        pub config_only: bool,
        /// The containers attached, by container id. Empty in the list.
        pub containers: BTreeMap<String, NetworkContainer>,
        /// Driver options.
        pub options: BTreeMap<String, String>,
        /// Labels. Compose finds its networks by them.
        pub labels: BTreeMap<String, String>,
    }
}

wire! {
    /// The body of `POST /networks/{id}/connect`.
    pub struct NetworkConnectRequest {
        /// The container's id or name.
        pub container: String,
        /// Aliases and addresses for the new attachment.
        pub endpoint_config: Option<EndpointSettings>,
    }
}

wire! {
    /// The body of `POST /networks/{id}/disconnect`.
    pub struct NetworkDisconnectRequest {
        /// The container's id or name.
        pub container: String,
        /// Disconnect even if the container is gone or will not let go.
        pub force: bool,
    }
}

wire! {
    /// The answer to `POST /networks/prune`.
    pub struct NetworkPruneResponse {
        /// The names removed.
        pub networks_deleted: Vec<String>,
    }
}
