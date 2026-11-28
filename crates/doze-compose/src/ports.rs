//! Published ports: the model, and the short syntax (`8080:80`, `127.0.0.1:8000-8002:80-82/udp`, `[::1]:80:80`).

use std::net::IpAddr;

use serde::Serialize;

/// One container port and how it is published on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Port {
    /// The host address to bind, when the file gives one. No address means all of them.
    pub host_ip: Option<String>,
    /// The host port as written: a port, or a range (`8000-8010`) to pick one from. `None` lets the engine
    /// choose. The long syntax takes any text here, as Compose does; see `published_range`.
    pub published: Option<String>,
    /// `published` as numbers, first and last port (the same for a single port), when it reads as that.
    pub published_range: Option<(u16, u16)>,
    /// The port inside the container.
    pub target: u16,
    /// `tcp`, `udp` or `sctp`.
    pub protocol: String,
    /// `ingress` (the default) or `host`.
    pub mode: String,
    /// A name for the port, from the long syntax.
    pub name: Option<String>,
    /// The application protocol (`http`, ...), from the long syntax.
    pub app_protocol: Option<String>,
}

/// A port specification that cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PortError {
    /// No container port.
    #[error("no container port: expected [host-ip:][host-port:]container-port[/protocol]")]
    NoContainerPort,
    /// The protocol is not one Docker knows.
    #[error("invalid protocol {0:?}: expected tcp, udp or sctp")]
    Protocol(String),
    /// The host address is not an IP address.
    #[error("invalid host IP address {0:?}")]
    HostIp(String),
    /// A port or a range of ports is not a number from 0 to 65535, or the range runs backwards.
    #[error(
        "invalid {which} port {value:?}: expected a number from 0 to 65535 or a range like 8000-8010"
    )]
    Range {
        /// `host` or `container`.
        which: &'static str,
        /// The text given.
        value: String,
    },
    /// The host range and the container range have different lengths.
    #[error("the host range {host} and the container range {container} are not the same length")]
    RangeMismatch {
        /// The host range.
        host: String,
        /// The container range.
        container: String,
    },
}

/// Reads one entry of the short `ports` syntax. A container range gives one [`Port`] per port.
///
/// The forms are `CONTAINER`, `HOST:CONTAINER`, `IP:HOST:CONTAINER` and `IP::CONTAINER`, each optionally
/// followed by `/tcp`, `/udp` or `/sctp`. `HOST` and `CONTAINER` may be ranges of the same length; a host range
/// with a single container port is kept as a range to choose from. An IPv6 address goes in brackets.
///
/// # Errors
/// [`PortError`] says which part is wrong.
pub fn parse_port(spec: &str) -> Result<Vec<Port>, PortError> {
    let parts: Vec<&str> = spec.split(':').collect();
    let (ip, host, container) = match parts.as_slice() {
        [container] => (String::new(), "", *container),
        [host, container] => (String::new(), *host, *container),
        [ip @ .., host, container] => (ip.join(":"), *host, *container),
        [] => return Err(PortError::NoContainerPort),
    };
    let (container, protocol) = container.split_once('/').unwrap_or((container, ""));
    if container.is_empty() {
        return Err(PortError::NoContainerPort);
    }
    let protocol = if protocol.is_empty() {
        "tcp".to_owned()
    } else {
        protocol.to_ascii_lowercase()
    };
    if !matches!(protocol.as_str(), "tcp" | "udp" | "sctp") {
        return Err(PortError::Protocol(clip(&protocol)));
    }
    let host_ip = host_ip(&ip)?;
    let (start, end) = range(container, "container")?;
    let host_range = if host.is_empty() {
        None
    } else {
        Some(range(host, "host")?)
    };
    if let Some((host_start, host_end)) = host_range
        && end != start
        && end - start != host_end - host_start
    {
        return Err(PortError::RangeMismatch {
            host: clip(host),
            container: clip(container),
        });
    }
    let mut ports: Vec<Port> = (start..=end)
        .map(|target| {
            let published = host_range.map(|(host_start, host_end)| {
                let offset = u32::from(target - start);
                if start == end && host_start != host_end {
                    format!("{host_start}-{host_end}")
                } else {
                    (u32::from(host_start) + offset).to_string()
                }
            });
            let published_range = published.as_deref().and_then(port_range);
            Port {
                host_ip: host_ip.clone(),
                published,
                published_range,
                target,
                protocol: protocol.clone(),
                mode: "ingress".to_owned(),
                name: None,
                app_protocol: None,
            }
        })
        .collect();
    // Compose orders the ports of one entry by their text ("100/tcp" before "99/tcp").
    ports.sort_by_key(|p| p.target.to_string());
    Ok(ports)
}

/// A port (`8080`) or a range (`8000-8010`) as numbers, when the text is one.
#[must_use]
pub fn port_range(text: &str) -> Option<(u16, u16)> {
    range(text, "host").ok()
}

fn host_ip(ip: &str) -> Result<Option<String>, PortError> {
    if ip.is_empty() {
        return Ok(None);
    }
    let bare = ip
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(ip);
    if bare.parse::<IpAddr>().is_err() {
        return Err(PortError::HostIp(clip(ip)));
    }
    Ok(Some(bare.to_owned()))
}

fn range(text: &str, which: &'static str) -> Result<(u16, u16), PortError> {
    let bad = || PortError::Range {
        which,
        value: clip(text),
    };
    let number = |s: &str| {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        s.parse::<u16>().map_err(|_| bad())
    };
    let (start, end) = match text.split_once('-') {
        Some((a, b)) => (number(a)?, number(b)?),
        None => (number(text)?, number(text)?),
    };
    if end < start {
        return Err(bad());
    }
    Ok((start, end))
}

fn clip(s: &str) -> String {
    s.chars().take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(spec: &str) -> Port {
        let mut ports = parse_port(spec).unwrap();
        assert_eq!(ports.len(), 1, "{spec}");
        ports.remove(0)
    }

    fn brief(spec: &str) -> Vec<String> {
        parse_port(spec)
            .unwrap()
            .iter()
            .map(|p| {
                let ip = p.host_ip.clone().unwrap_or_default();
                let published = p.published.clone().unwrap_or_default();
                format!("{ip}|{published}|{}|{}", p.target, p.protocol)
            })
            .collect()
    }

    #[test]
    fn single_ports() {
        assert_eq!(brief("80"), ["||80|tcp"]);
        assert_eq!(brief("8080:80"), ["|8080|80|tcp"]);
        assert_eq!(brief("8080:80/udp"), ["|8080|80|udp"]);
        assert_eq!(brief("53:53/UDP"), ["|53|53|udp"]);
        assert_eq!(brief("127.0.0.1:8080:80"), ["127.0.0.1|8080|80|tcp"]);
        assert_eq!(brief("127.0.0.1::80"), ["127.0.0.1||80|tcp"]);
        assert_eq!(brief("0.0.0.0:5432:5432/tcp"), ["0.0.0.0|5432|5432|tcp"]);
        assert_eq!(one("80").mode, "ingress");
        assert_eq!(one("8080:80").published_range, Some((8080, 8080)));
        assert_eq!(one("8000-8010:80").published_range, Some((8000, 8010)));
        assert_eq!(one("80").published_range, None);
        assert_eq!(port_range("90-80"), None);
    }

    #[test]
    fn ipv6_host_addresses() {
        assert_eq!(brief("[::1]:8080:80"), ["::1|8080|80|tcp"]);
        assert_eq!(brief("[::]:53:53/udp"), ["::|53|53|udp"]);
        assert_eq!(brief("[2001:db8::1]::80"), ["2001:db8::1||80|tcp"]);
        assert_eq!(brief("::1:8080:80"), ["::1|8080|80|tcp"]);
    }

    #[test]
    fn ranges() {
        assert_eq!(
            brief("3000-3002"),
            ["||3000|tcp", "||3001|tcp", "||3002|tcp"]
        );
        assert_eq!(
            brief("8000-8001:9000-9001"),
            ["|8000|9000|tcp", "|8001|9001|tcp"]
        );
        assert_eq!(brief("8000-8010:80"), ["|8000-8010|80|tcp"]);
        assert_eq!(
            brief("127.0.0.1:5000-5001:6000-6001/udp"),
            ["127.0.0.1|5000|6000|udp", "127.0.0.1|5001|6001|udp"]
        );
        assert_eq!(brief("99-100"), ["||100|tcp", "||99|tcp"]);
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(parse_port(""), Err(PortError::NoContainerPort));
        assert_eq!(parse_port("8080:"), Err(PortError::NoContainerPort));
        assert_eq!(parse_port("/tcp"), Err(PortError::NoContainerPort));
        assert!(matches!(parse_port("80/icmp"), Err(PortError::Protocol(_))));
        assert!(matches!(
            parse_port("localhost:80:80"),
            Err(PortError::HostIp(_))
        ));
        assert!(matches!(
            parse_port("[::1:80:80"),
            Err(PortError::HostIp(_))
        ));
        assert!(matches!(
            parse_port("70000"),
            Err(PortError::Range {
                which: "container",
                ..
            })
        ));
        assert!(matches!(
            parse_port("http:80"),
            Err(PortError::Range { which: "host", .. })
        ));
        assert!(matches!(parse_port("90-80"), Err(PortError::Range { .. })));
        assert!(matches!(parse_port("+80"), Err(PortError::Range { .. })));
        assert!(matches!(
            parse_port("1-3:1-2"),
            Err(PortError::RangeMismatch { .. })
        ));
    }
}
