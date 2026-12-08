//! Which `.doze` name a container gets, and which of its ports the front door sends `http://<name>` to.
//!
//! - A container on its own: `<name>.containers.doze`, its Docker name made a DNS label (`web_1` is `web-1`).
//! - A Compose service: `<service>.<project>.containers.doze` for its first replica, so the name does not change with
//!   Compose's numbering; replicas past the first keep their own (`blog-web-2.containers.doze`).
//! - A name that is no DNS label (nothing left once mapped, or past 63 bytes) gets none: the container is still
//!   reached on its ports.

use std::collections::BTreeMap;

use doze_runspec::Protocol;
use doze_runspec::net::Published;

/// The zone's subdomain for the engine's containers.
pub(crate) const ZONE: &str = "containers.doze";

const PROJECT: &str = "com.docker.compose.project";
const SERVICE: &str = "com.docker.compose.service";
const NUMBER: &str = "com.docker.compose.container-number";

/// A DNS label is at most 63 bytes (RFC 1035 §2.3.4).
const LABEL_MOST: usize = 63;

/// One DNS label from a name, as doze names make them (lowercase `[a-z0-9-]`, no dash at either end); `None` when
/// nothing is left or it is too long to be a label.
fn label(s: &str) -> Option<String> {
    let l = doze_names::label(s);
    (!l.is_empty() && l.len() <= LABEL_MOST).then_some(l)
}

/// The host a container is named by, from its Docker name and labels; `None` when it can have none.
pub(crate) fn host_for(name: &str, labels: &BTreeMap<String, String>) -> Option<String> {
    let first = labels.get(NUMBER).is_none_or(|n| n.trim() == "1");
    if let (Some(project), Some(service), true) = (labels.get(PROJECT), labels.get(SERVICE), first)
        && let (Some(p), Some(s)) = (label(project), label(service))
    {
        return Some(format!("{s}.{p}.{ZONE}"));
    }
    label(name).map(|l| format!("{l}.{ZONE}"))
}

/// The ports people serve web pages on, in the order one is picked when a container publishes more than one.
const WEB: &[u16] = &[80, 8080, 3000, 8000, 5000, 4000, 5173, 8888, 4200, 9000];

/// The published TCP port `http://<name>` goes to through the front door: the container's web port if it publishes
/// one, else its only TCP port; `None` when it publishes several and none is a web port (the front door would send
/// a browser to, say, postgres). Of the IPv4 and IPv6 bindings Docker makes for one port, the IPv4 one.
pub(crate) fn front_port(published: &[Published]) -> Option<&Published> {
    let mut tcp: Vec<&Published> = published
        .iter()
        .filter(|p| p.protocol == Protocol::Tcp)
        .collect();
    tcp.sort_by_key(|p| p.host_ip.is_ipv6());
    tcp.dedup_by_key(|p| p.host_port);
    let web = WEB
        .iter()
        .find_map(|w| tcp.iter().find(|p| p.container_port == *w));
    match (web, tcp.as_slice()) {
        (Some(p), _) | (None, [p]) => Some(*p),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_container_on_its_own_is_named_by_its_docker_name_as_a_label() {
        let none = BTreeMap::new();
        assert_eq!(host_for("web", &none).unwrap(), "web.containers.doze");
        assert_eq!(host_for("Web_1", &none).unwrap(), "web-1.containers.doze");
        assert_eq!(
            host_for("my.site", &none).unwrap(),
            "my-site.containers.doze"
        );
        assert_eq!(
            host_for("quirky_einstein", &none).unwrap(),
            "quirky-einstein.containers.doze"
        );
        assert_eq!(host_for("___", &none), None);
        assert_eq!(host_for(&"a".repeat(64), &none), None);
        assert!(host_for(&"a".repeat(63), &none).is_some());
    }

    #[test]
    fn a_compose_service_is_named_under_its_project_and_later_replicas_by_their_own_names() {
        let first = labels(&[(PROJECT, "Blog"), (SERVICE, "web"), (NUMBER, "1")]);
        assert_eq!(
            host_for("blog-web-1", &first).unwrap(),
            "web.blog.containers.doze"
        );
        let unnumbered = labels(&[(PROJECT, "blog"), (SERVICE, "db")]);
        assert_eq!(
            host_for("blog-db-1", &unnumbered).unwrap(),
            "db.blog.containers.doze"
        );
        let second = labels(&[(PROJECT, "blog"), (SERVICE, "web"), (NUMBER, "2")]);
        assert_eq!(
            host_for("blog-web-2", &second).unwrap(),
            "blog-web-2.containers.doze"
        );
        // A project that is no label falls back to the container's own name.
        let odd = labels(&[(PROJECT, "__"), (SERVICE, "web")]);
        assert_eq!(host_for("x", &odd).unwrap(), "x.containers.doze");
    }

    fn port(host: u16, inside: u16, protocol: Protocol) -> Published {
        Published {
            container: "c".into(),
            host_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            host_port: host,
            protocol,
            container_ip: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
            container_port: inside,
        }
    }

    #[test]
    fn the_front_door_goes_to_the_web_port_or_the_only_one() {
        assert_eq!(front_port(&[]), None);
        assert_eq!(
            front_port(&[port(8080, 80, Protocol::Tcp)]).map(|p| p.host_port),
            Some(8080)
        );
        assert_eq!(
            front_port(&[port(15432, 5432, Protocol::Tcp)]).map(|p| p.host_port),
            Some(15432)
        );
        let both = [
            port(15432, 5432, Protocol::Tcp),
            port(18080, 8080, Protocol::Tcp),
        ];
        assert_eq!(front_port(&both).map(|p| p.host_port), Some(18080));
        let neither = [port(1, 5432, Protocol::Tcp), port(2, 6379, Protocol::Tcp)];
        assert_eq!(front_port(&neither), None);
        assert_eq!(front_port(&[port(53, 53, Protocol::Udp)]), None);
    }
}
