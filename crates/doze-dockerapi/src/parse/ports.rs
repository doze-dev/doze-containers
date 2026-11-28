use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use crate::body::{Empty, PortMap};
use crate::error::ApiError;

/// The transport of a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PortProto {
    /// `tcp`, also what a port without a protocol means.
    Tcp,
    /// `udp`.
    Udp,
    /// `sctp`.
    Sctp,
}

impl PortProto {
    /// The word on the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Sctp => "sctp",
        }
    }
}

/// A port inside a container: the key of `ExposedPorts` and `PortBindings`, `80/tcp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContainerPort {
    /// The port number.
    pub port: u16,
    /// The transport.
    pub proto: PortProto,
}

fn bad_port(spec: &str) -> ApiError {
    ApiError::bad_request(format!(
        "invalid port specification: {:?}",
        super::excerpt(spec)
    ))
}

fn port_number(s: &str) -> Option<u16> {
    (!s.is_empty() && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

impl FromStr for ContainerPort {
    type Err = ApiError;

    /// Reads `80`, `80/tcp`, `53/udp`, `9999/sctp`. The protocol may be in any case.
    fn from_str(s: &str) -> Result<Self, ApiError> {
        let (port, proto) = s.split_once('/').unwrap_or((s, "tcp"));
        let proto = match proto.to_ascii_lowercase().as_str() {
            "tcp" => PortProto::Tcp,
            "udp" => PortProto::Udp,
            "sctp" => PortProto::Sctp,
            _ => return Err(bad_port(s)),
        };
        let port = port_number(port).ok_or_else(|| bad_port(s))?;
        Ok(Self { port, proto })
    }
}

impl fmt::Display for ContainerPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.port, self.proto.as_str())
    }
}

/// The host side of a published port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPort {
    /// An empty `HostPort`, or `0`: the engine picks a free port.
    Ephemeral,
    /// One port.
    Fixed(u16),
    /// `8000-8010`: the engine picks a free port in the range.
    Range(u16, u16),
}

impl FromStr for HostPort {
    type Err = ApiError;

    fn from_str(s: &str) -> Result<Self, ApiError> {
        if s.is_empty() || s == "0" {
            return Ok(Self::Ephemeral);
        }
        let bad = || ApiError::bad_request(format!("invalid host port: {:?}", super::excerpt(s)));
        match s.split_once('-') {
            None => port_number(s)
                .filter(|p| *p != 0)
                .map(Self::Fixed)
                .ok_or_else(bad),
            Some((low, high)) => match (port_number(low), port_number(high)) {
                (Some(low), Some(high)) if low != 0 && low <= high => Ok(Self::Range(low, high)),
                _ => Err(bad()),
            },
        }
    }
}

/// One published port: a container port and where on the host it should be reachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// The port in the container.
    pub container: ContainerPort,
    /// The host address to listen on; `None` (an empty `HostIp`) is every address.
    pub host_ip: Option<IpAddr>,
    /// The host port.
    pub host_port: HostPort,
}

/// Reads `ExposedPorts`: its keys, checked.
///
/// # Errors
/// A 400 naming the first key that is not a port.
pub fn parse_exposed_ports(
    exposed: &BTreeMap<String, Empty>,
) -> Result<Vec<ContainerPort>, ApiError> {
    exposed.keys().map(|key| key.parse()).collect()
}

/// Reads `PortBindings` into a flat list, one entry per binding. A port with a `null` or empty list is exposed
/// and not published, so it gives no entry.
///
/// # Errors
/// A 400 naming the first key that is not a port, host address that is not an IP, or host port that is not one.
pub fn parse_port_bindings(bindings: &PortMap) -> Result<Vec<Published>, ApiError> {
    let mut out = Vec::new();
    for (key, list) in bindings {
        let container: ContainerPort = key.parse()?;
        for binding in list.iter().flatten() {
            let ip = binding
                .host_ip
                .trim_start_matches('[')
                .trim_end_matches(']');
            let host_ip = if ip.is_empty() {
                None
            } else {
                Some(ip.parse::<IpAddr>().map_err(|_| {
                    ApiError::bad_request(format!(
                        "invalid IP address in port binding: {:?}",
                        super::excerpt(ip)
                    ))
                })?)
            };
            out.push(Published {
                container,
                host_ip,
                host_port: binding.host_port.parse()?,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::HostConfig;

    #[test]
    fn container_ports() {
        let p = |s: &str| s.parse::<ContainerPort>();
        assert_eq!(
            p("80/tcp").unwrap(),
            ContainerPort {
                port: 80,
                proto: PortProto::Tcp
            }
        );
        assert_eq!(
            p("80").unwrap(),
            ContainerPort {
                port: 80,
                proto: PortProto::Tcp
            }
        );
        assert_eq!(
            p("53/UDP").unwrap(),
            ContainerPort {
                port: 53,
                proto: PortProto::Udp
            }
        );
        assert_eq!(p("65535/sctp").unwrap().to_string(), "65535/sctp");
        assert_eq!(p("0/tcp").unwrap().port, 0);
        for bad in [
            "",
            "/tcp",
            "80/",
            "80/icmp",
            "65536",
            "-1",
            "80/tcp/udp",
            "8o",
            "+80",
            " 80",
            "80-81/tcp",
            "000080",
        ] {
            assert_eq!(p(bad).unwrap_err().status(), 400, "{bad}");
        }
    }

    #[test]
    fn host_ports() {
        let h = |s: &str| s.parse::<HostPort>();
        assert_eq!(h("").unwrap(), HostPort::Ephemeral);
        assert_eq!(h("0").unwrap(), HostPort::Ephemeral);
        assert_eq!(h("8080").unwrap(), HostPort::Fixed(8080));
        assert_eq!(h("8000-8010").unwrap(), HostPort::Range(8000, 8010));
        assert_eq!(h("8000-8000").unwrap(), HostPort::Range(8000, 8000));
        for bad in ["x", "8010-8000", "0-10", "70000", "1-", "-1", "1-2-3"] {
            assert!(h(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bindings_as_the_cli_sends_them() {
        let host: HostConfig = serde_json::from_str(
            r#"{"PortBindings":{"80/tcp":[{"HostIp":"","HostPort":"8080"},{"HostIp":"127.0.0.1","HostPort":""}],
                "53/udp":[{"HostIp":"::1","HostPort":"5300-5310"}],"443/tcp":null,"9/tcp":[]}}"#,
        )
        .unwrap();
        let got = parse_port_bindings(&host.port_bindings).unwrap();
        let tcp80 = ContainerPort {
            port: 80,
            proto: PortProto::Tcp,
        };
        assert_eq!(
            got,
            [
                Published {
                    container: "53/udp".parse().unwrap(),
                    host_ip: Some("::1".parse().unwrap()),
                    host_port: HostPort::Range(5300, 5310)
                },
                Published {
                    container: tcp80,
                    host_ip: None,
                    host_port: HostPort::Fixed(8080)
                },
                Published {
                    container: tcp80,
                    host_ip: Some("127.0.0.1".parse().unwrap()),
                    host_port: HostPort::Ephemeral
                },
            ]
        );
        for bad in [
            r#"{"PortBindings":{"http":[{"HostPort":"1"}]}}"#,
            r#"{"PortBindings":{"80/tcp":[{"HostIp":"localhost","HostPort":"1"}]}}"#,
            r#"{"PortBindings":{"80/tcp":[{"HostPort":"http"}]}}"#,
        ] {
            let host: HostConfig = serde_json::from_str(bad).unwrap();
            assert_eq!(
                parse_port_bindings(&host.port_bindings)
                    .unwrap_err()
                    .status(),
                400,
                "{bad}"
            );
        }
    }

    #[test]
    fn exposed() {
        let exposed: BTreeMap<String, Empty> =
            serde_json::from_str(r#"{"80/tcp":{},"53/udp":{}}"#).unwrap();
        assert_eq!(parse_exposed_ports(&exposed).unwrap().len(), 2);
        let bad: BTreeMap<String, Empty> = serde_json::from_str(r#"{"web":{}}"#).unwrap();
        assert!(parse_exposed_ports(&bad).is_err());
    }
}
