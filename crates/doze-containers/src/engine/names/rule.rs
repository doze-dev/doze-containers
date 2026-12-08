//! Which `.doze` name a container gets, and what its labels say about its names.
//!
//! - A container on its own: `<name>.containers.doze`, its Docker name made a DNS label (`web_1` is `web-1`).
//! - A Compose service: `<service>.<project>.containers.doze` for its first replica, so the name does not change with
//!   Compose's numbering; replicas past the first keep their own (`blog-web-2.containers.doze`).
//! - A name that is no DNS label (nothing left once mapped, or past 63 bytes) gets none: the container is still
//!   reached on its ports.
//! - `dev.doze.names=off`: no name at all (its ports are then reached only where it publishes them).
//! - `dev.doze.http-port=8080` (or `8443:https`): the port `http://<name>` goes to, found by no probe (OrbStack's
//!   `dev.orbstack.http-port`).

use std::collections::BTreeMap;

/// The zone's subdomain for the engine's containers.
pub(crate) const ZONE: &str = doze_names::labels::CONTAINERS_ZONE;

/// The label that has a container trust the doze root (`--label dev.doze.ca=true`): off for a plain `docker run`.
pub(crate) const TRUST_LABEL: &str = "dev.doze.ca";

/// The label that turns a container's names off.
pub(crate) const NAMES_LABEL: &str = "dev.doze.names";

/// The label that fixes the web port.
pub(crate) const HTTP_PORT_LABEL: &str = "dev.doze.http-port";

/// Whether a label's value says yes (`true`, `1`, `on`, `yes`, any case).
pub(crate) fn truthy(value: Option<&String>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "on" | "yes"
        )
    })
}

/// Whether the container asked for no names (`dev.doze.names=off`, `false`, `0`, `no`).
pub(crate) fn names_off(labels: &BTreeMap<String, String>) -> bool {
    labels.get(NAMES_LABEL).is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "false" | "0" | "no"
        )
    })
}

/// The web port its label fixes, and whether it speaks https: `8080`, `8443:https`. Anything else is no port.
pub(crate) fn http_port(labels: &BTreeMap<String, String>) -> Option<(u16, bool)> {
    let v = labels.get(HTTP_PORT_LABEL)?.trim().to_ascii_lowercase();
    let (port, https) = match v.split_once(':') {
        Some((p, "https")) => (p, true),
        Some((p, "http")) => (p, false),
        Some(_) => return None,
        None => (v.as_str(), false),
    };
    port.parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .map(|p| (p, https))
}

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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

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

    #[test]
    fn labels_turn_names_off_and_fix_the_web_port() {
        assert!(names_off(&labels(&[(NAMES_LABEL, "off")])));
        assert!(names_off(&labels(&[(NAMES_LABEL, " FALSE ")])));
        assert!(!names_off(&labels(&[(NAMES_LABEL, "on")])));
        assert!(!names_off(&BTreeMap::new()));
        assert_eq!(
            http_port(&labels(&[(HTTP_PORT_LABEL, "8080")])),
            Some((8080, false))
        );
        assert_eq!(
            http_port(&labels(&[(HTTP_PORT_LABEL, "8443:https")])),
            Some((8443, true))
        );
        assert_eq!(
            http_port(&labels(&[(HTTP_PORT_LABEL, "3000:HTTP")])),
            Some((3000, false))
        );
        for bad in ["0", "x", "80:ftp", "70000", ""] {
            assert_eq!(http_port(&labels(&[(HTTP_PORT_LABEL, bad)])), None, "{bad}");
        }
        assert!(truthy(Some(&"Yes".to_owned())));
        assert!(!truthy(None));
    }
}
