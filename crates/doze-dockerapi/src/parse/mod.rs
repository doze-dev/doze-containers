//! The small languages inside Docker's strings.
//!
//! A create request is JSON, and inside the JSON are strings with their own rules: `8080:80/tcp`, `/host:/ctr:ro,z`,
//! `on-failure`, `SIGTERM`, `ctrl-p,ctrl-q`, `10m`. Each has a parser here that either gives a typed value or the
//! 400 a client should see.

mod bind;
mod duration;
mod mount;
mod names;
mod ports;
mod signal;
mod time;

pub use bind::{Bind, BindSource, Selinux, parse_bind, validate_volume_name};
pub use duration::{MIN_HEALTH_DURATION_NANOS, parse_go_duration, validate_healthcheck};
pub use mount::{MountKind, validate_mount};
pub use names::{
    DEFAULT_DETACH_KEYS, RestartPolicyKind, parse_detach_keys, parse_restart_policy, resolve_id,
    validate_container_name,
};
pub use ports::{
    ContainerPort, HostPort, PortProto, Published, parse_exposed_ports, parse_port_bindings,
};
pub use signal::{Signal, parse_signal};
pub use time::{Timestamp, parse_timestamp};

/// At most 80 characters of what a client sent, for an error message.
pub(crate) fn excerpt(s: &str) -> String {
    s.chars().take(80).collect()
}
