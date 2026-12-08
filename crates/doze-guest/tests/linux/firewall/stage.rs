//! The stage of the firewall test: namespaces for the VM, the outside and nine containers, and who answers there.

use std::net::IpAddr;
use std::os::fd::AsFd as _;
use std::process::{Command, Stdio};
use std::time::Duration;

use doze_runspec::Protocol;
use doze_runspec::net::{Cidr, NetworkPolicy, Policy, Published};

pub(super) const UPLINK: &str = "192.168.64.2";
pub(super) const OUTSIDE: &str = "1.1.1.1";

/// (name, bridge, IPv4 address, IPv6 address)
pub(super) const NODES: [(&str, &str, &str, Option<&str>); 9] = [
    ("a1", "br-a", "172.18.0.2", None),
    ("a2", "br-a", "172.18.0.3", None),
    ("b1", "br-b", "172.19.0.2", Some("fd00:19::2")),
    ("i1", "br-int", "172.20.0.2", None),
    ("i2", "br-int", "172.20.0.3", None),
    ("n1", "br-nm", "10.77.0.2", None),
    ("q1", "br-q", "172.21.0.2", None),
    ("q2", "br-q", "172.21.0.3", None),
    ("b2", "br-b", "172.19.0.3", Some("fd00:19::3")),
];

pub(super) fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

pub(super) fn sh(script: &str) -> (bool, String) {
    let out = Command::new("sh")
        .args(["-c", script])
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    )
}

pub(super) fn must(script: &str) -> String {
    let (ok, out) = sh(script);
    assert!(ok, "failed: {script}\n{out}");
    out
}

/// Runs a script in one of the stage's namespaces.
pub(super) fn within(node: &str, script: &str) -> (bool, String) {
    sh(&format!(
        "ip netns exec fw-{node} sh -c '{}' 2>/dev/null",
        script.replace('\'', "'\\''")
    ))
}

pub(super) fn network(
    name: &str,
    bridge: &str,
    subnets: &[&str],
    gateways: &[&str],
) -> NetworkPolicy {
    let cidr = |text: &&str| {
        let (address, prefix) = text.split_once('/').unwrap();
        Cidr::new(ip(address), prefix.parse().unwrap()).unwrap()
    };
    NetworkPolicy {
        name: name.to_owned(),
        bridge: bridge.to_owned(),
        subnets: subnets.iter().map(cidr).collect(),
        gateways: gateways.iter().map(|g| ip(g)).collect(),
        internal: false,
        inter_container: true,
        masquerade: true,
    }
}

pub(super) fn published(
    host: &str,
    port: u16,
    protocol: Protocol,
    to: &str,
    to_port: u16,
) -> Published {
    let (host_ip, container_ip) = (ip(host), ip(to));
    Published {
        container: "c".to_owned(),
        host_ip,
        host_port: port,
        protocol,
        container_ip,
        container_port: to_port,
    }
}

pub(super) fn policy() -> Policy {
    let mut internal = network("int", "br-int", &["172.20.0.0/16"], &[]);
    internal.internal = true;
    let mut plain = network("nm", "br-nm", &["10.77.0.0/24"], &["10.77.0.1"]);
    plain.masquerade = false;
    let mut quiet = network("q", "br-q", &["172.21.0.0/16"], &["172.21.0.1"]);
    quiet.inter_container = false;
    Policy {
        networks: vec![
            network("a", "br-a", &["172.18.0.0/16"], &["172.18.0.1"]),
            network(
                "b",
                "br-b",
                &["172.19.0.0/16", "fd00:19::/64"],
                &["172.19.0.1", "fd00:19::1"],
            ),
            internal,
            plain,
            quiet,
        ],
        published: vec![
            published("0.0.0.0", 8080, Protocol::Tcp, "172.18.0.2", 80),
            published("0.0.0.0", 5353, Protocol::Udp, "172.19.0.2", 53),
            published(UPLINK, 9000, Protocol::Tcp, "172.19.0.2", 80),
            published("::", 8081, Protocol::Tcp, "fd00:19::2", 80),
        ],
        host_addresses: vec![ip(UPLINK)],
        named: Vec::new(),
    }
}

/// Applies a policy in the namespace that plays the VM. The agent's binary does it; the answer is its output.
pub(super) fn apply(policy: &Policy) -> String {
    let request = serde_json::json!({ "policy": policy, "uplink": { "interface": "eth0", "addresses": [UPLINK] } });
    std::fs::write("/tmp/fw-policy.json", request.to_string()).unwrap();
    sh(&format!(
        "ip netns exec fw-vm {} --nft-apply < /tmp/fw-policy.json",
        crate::AGENT
    ))
    .1
}

/// A machine that answers a TCP connection on 80 and a datagram on 53 with its name. The TCP side is socat; the
/// UDP side is threads of this test that have stepped into the machine's namespace to open their sockets, one
/// per address, so that an answer comes from the address that was asked.
pub(super) fn responders(node: &'static str, addresses: Vec<IpAddr>) {
    let tcp = format!("socat TCP6-LISTEN:80,fork,reuseaddr SYSTEM:\"echo PONG {node}\" &");
    must(&format!(
        "ip netns exec fw-{node} sh -c '{tcp}' >/dev/null 2>&1"
    ));
    for address in addresses {
        let (ready, bound) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let space = std::fs::File::open(format!("/var/run/netns/fw-{node}")).unwrap();
            let network = rustix::thread::LinkNameSpaceType::Network;
            rustix::thread::move_into_link_name_space(space.as_fd(), Some(network)).unwrap();
            let socket = std::net::UdpSocket::bind((address, 53)).unwrap();
            ready.send(()).unwrap();
            let mut datagram = [0u8; 64];
            while let Ok((_, sender)) = socket.recv_from(&mut datagram) {
                let _ = socket.send_to(format!("PONG {node}\n").as_bytes(), sender);
            }
        });
        bound.recv().unwrap();
    }
}

/// Builds the stage: the VM with its uplink and five bridges, the outside, nine containers.
pub(super) fn stage(policy: &Policy) {
    let mut script = String::from(
        "set -e\nip netns add fw-vm; ip netns add fw-out\nip link add fwup type veth peer name fwout\n",
    );
    script += "ip link set fwup netns fw-vm name eth0; ip link set fwout netns fw-out name eth0\n";
    script += "vm() { ip netns exec fw-vm \"$@\"; }; out() { ip netns exec fw-out \"$@\"; }\n";
    script += "vm ip link set lo up; vm ip addr add 192.168.64.2/24 dev eth0; vm ip link set eth0 up; vm ip route add default via 192.168.64.1\n";
    script += "vm sysctl -qw net.ipv4.ip_forward=1 net.ipv6.conf.all.forwarding=1\n";
    // The guest kernel has no br_netfilter: a frame between two ports of a bridge is never shown to the IP
    // rules. Docker's host has the module; in this namespace it is told to stay out, as the agent tells it.
    script += "vm sysctl -qw net.bridge.bridge-nf-call-iptables=0 net.bridge.bridge-nf-call-ip6tables=0 net.bridge.bridge-nf-call-arptables=0 2>/dev/null || true\n";
    script += "out ip link set lo up; out ip addr add 192.168.64.1/24 dev eth0; out ip link set eth0 up; out ip addr add 1.1.1.1/32 dev lo\n";
    // The outside knows a way to the containers' addresses, so that what stops it is the firewall. It knows
    // none to the network without masquerade: an answer to an unrewritten source has nowhere to go.
    script += "out ip route add 172.16.0.0/12 via 192.168.64.2\n";
    for network in &policy.networks {
        let bridge = &network.bridge;
        script += &format!("vm ip link add {bridge} type bridge; vm ip link set {bridge} up\n");
        // An internal network's bridge has an address too (the VM reaches its containers); the policy does not
        // list it as a gateway, and its containers get no route through it.
        for subnet in &network.subnets {
            let nodad = if subnet.is_ipv4() { "" } else { " nodad" };
            script += &format!(
                "vm ip addr add {}/{} dev {bridge}{nodad}\n",
                subnet.nth(1).unwrap(),
                subnet.prefix()
            );
        }
    }
    for (name, bridge, v4, v6) in NODES {
        let network = policy.networks.iter().find(|n| n.bridge == bridge).unwrap();
        script +=
            &format!("ip netns add fw-{name}; ip link add v{name} type veth peer name c{name}\n");
        script += &format!(
            "ip link set v{name} netns fw-vm; vm ip link set v{name} master {bridge}; vm ip link set v{name} up\n"
        );
        script += &format!(
            "ip link set c{name} netns fw-{name} name eth0\nn() {{ ip netns exec fw-{name} \"$@\"; }}\n"
        );
        script += &format!(
            "n ip link set lo up; n ip link set eth0 up; n ip addr add {v4}/{} dev eth0\n",
            network.subnets[0].prefix()
        );
        if !network.inter_container {
            // What the agent does for `inter_container == false`: the ports of the bridge cannot reach each other.
            script += &format!("vm bridge link set dev v{name} isolated on\n");
        }
        if let Some(gateway) = network.gateways.first() {
            script += &format!("n ip route add default via {gateway}\n");
        }
        if let (Some(v6), Some(gateway)) = (v6, network.gateways.get(1)) {
            script += &format!(
                "n ip addr add {v6}/64 dev eth0 nodad; n ip -6 route add default via {gateway}\n"
            );
        }
    }
    must(&script);
    for (name, _, v4, v6) in NODES {
        responders(name, [Some(v4), v6].into_iter().flatten().map(ip).collect());
    }
    let bridges = policy
        .networks
        .iter()
        .flat_map(|n| n.subnets.iter().filter_map(|s| s.nth(1)));
    responders("vm", bridges.chain([ip(UPLINK)]).collect());
    responders("out", vec![ip(OUTSIDE), ip("192.168.64.1")]);
    std::thread::sleep(Duration::from_millis(500));
}

pub(super) fn strike() {
    let (_, spaces) = sh("ip netns list | cut -d' ' -f1 | grep '^fw-'");
    for space in spaces.lines() {
        sh(&format!(
            "ip netns pids {space} | xargs -r kill -9 2>/dev/null; ip netns del {space}"
        ));
    }
}
