//! The engine's bridges on a Linux host that nothing holds any more.
//!
//! On a Linux host the agent's bridges are the host's own interfaces (`dzc0`, `dz-<network>`). They go when the
//! agent ends, but not when it is killed, nor when the engine's data is wiped under it. A bridge left that way
//! keeps its address and its route, and the next engine, which skips its own bridges' routes when it picks a
//! subnet, can pick the same one: the new network's containers then have no way out. So an agent that starts on a
//! host removes the engine's bridges that have no port: a new agent holds no network yet, and a bridge with a
//! port is in use by something.

use crate::netlink::replies::Link;

/// The engine's default bridge on a host.
pub const DEFAULT: &str = "dzc0";
/// What the engine's other bridges on a host are called.
pub const PREFIX: &str = "dz-";

/// Whether an interface is one of the engine's bridges by its name.
#[must_use]
pub fn is_ours(name: &str) -> bool {
    name == DEFAULT || name.starts_with(PREFIX)
}

/// The engine's bridges among `links` that no interface is a port of.
#[must_use]
pub fn unheld(links: &[Link]) -> Vec<&Link> {
    links
        .iter()
        .filter(|l| l.kind == "bridge" && is_ours(&l.name))
        .filter(|bridge| !links.iter().any(|l| l.master == bridge.index))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(index: u32, name: &str, kind: &str, master: u32) -> Link {
        Link {
            index,
            name: name.to_owned(),
            kind: kind.to_owned(),
            master,
            ..Link::default()
        }
    }

    #[test]
    fn only_the_engines_bridges_with_no_port_are_left_over() {
        let links = [
            link(1, "eth0", "", 0),
            link(2, "dzc0", "bridge", 0),
            link(3, "dz-4aeeec8e548f", "bridge", 0),
            link(4, "dz-48369e8ad2a0", "bridge", 0),
            link(5, "vd1", "veth", 4),
            link(6, "docker0", "bridge", 0),
            link(7, "dz-not-a-bridge", "veth", 0),
        ];
        let names: Vec<&str> = unheld(&links).iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["dzc0", "dz-4aeeec8e548f"]);
    }
}
