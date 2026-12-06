//! The firewall against a real kernel, with real packets.
//!
//! A network namespace stands for the VM; others stand for the outside and for containers on five bridges: two
//! ordinary networks, an internal one, one without masquerade, one without inter-container traffic. The rules
//! are applied by the agent's binary (`--nft-apply`, which is `nft::ruleset`, `nft::batch` and the netlink
//! sender), and every path is tried with a ping, a TCP connection and a UDP datagram; what comes back must be
//! what `doze_runspec::net::allowed` says, down to WHICH machine answered. `ip`, `nft` and `socat` here are the
//! test's own tools for building the stage and looking at it; the agent runs none of them.

mod stage;

use std::net::IpAddr;
use std::process::{Command, Stdio};
use std::time::Duration;

use doze_runspec::Protocol;
use doze_runspec::net::{Origin, Packet, Policy, Transport, Verdict, allowed};

use stage::{
    NODES, OUTSIDE, UPLINK, apply, ip, must, network, policy, published, sh, stage, strike, within,
};

/// Who answers at an address, when something delivered there is answered at all.
fn owner(address: IpAddr) -> Option<&'static str> {
    let node = NODES
        .iter()
        .find(|n| ip(n.2) == address || n.3.is_some_and(|v6| ip(v6) == address));
    node.map(|n| n.0)
        .or((address == ip(OUTSIDE)).then_some("out"))
}

/// What a probe must see, from the reference's verdict.
#[derive(Debug, PartialEq, Eq, Clone)]
enum Seen {
    /// No answer.
    Nothing,
    /// An answer; for TCP and UDP, from this machine.
    From(&'static str),
}

fn expected(policy: &Policy, packet: &Packet) -> Option<Seen> {
    let verdict = allowed(policy, packet);
    // The port the packet ends up at: the reference says for a container; for the VM itself it is the packet's.
    let lands_on = match (verdict, packet.transport) {
        (Verdict::ToContainer(_, port), _) | (Verdict::ToHost, Transport::Port(_, port)) => port,
        _ => 0,
    };
    let listening = match packet.transport {
        Transport::Port(Protocol::Tcp, _) => lands_on == 80,
        Transport::Port(_, _) => lands_on == 53,
        Transport::Icmp => true,
    };
    Some(match verdict {
        Verdict::Drop => Seen::Nothing,
        // Delivered to a port nobody listens on looks like a drop from here: not a probe worth making.
        Verdict::ToContainer(..) | Verdict::ToHost if !listening => return None,
        Verdict::ToContainer(address, _) => Seen::From(owner(address)?),
        Verdict::ToHost => Seen::From("vm"),
        // Unrewritten, the answer finds no way back; the VM's own packets carry its own address anyway.
        Verdict::ToOutside { masquerade } if masquerade || packet.from == Origin::Host => {
            if listening_outside(packet.transport) {
                Seen::From("out")
            } else {
                return None;
            }
        }
        Verdict::ToOutside { .. } => Seen::Nothing,
    })
}

fn listening_outside(transport: Transport) -> bool {
    matches!(
        transport,
        Transport::Icmp | Transport::Port(Protocol::Tcp, 80) | Transport::Port(Protocol::Udp, 53)
    )
}

fn probe(from: &str, to: IpAddr, transport: Transport) -> Seen {
    let (v6, bracketed) = if to.is_ipv4() {
        ("4", to.to_string())
    } else {
        ("6", format!("[{to}]"))
    };
    let script = match transport {
        Transport::Icmp => format!("ping -c1 -W1 {to} >/dev/null && echo PONG any"),
        Transport::Port(Protocol::Tcp, port) => format!("nc -w 1 {to} {port} </dev/null"),
        Transport::Port(_, port) => format!("echo hi | socat -t 0.5 - UDP{v6}:{bracketed}:{port}"),
    };
    let (_, out) = within(from, &script);
    // (socat ends a UDP conversation with an empty datagram, which is answered too: the first line is the answer.)
    match out.lines().next().unwrap_or_default().strip_prefix("PONG ") {
        Some("any") => Seen::From("any"),
        Some(name) => NODES
            .iter()
            .map(|n| n.0)
            .chain(["vm", "out"])
            .find(|n| *n == name)
            .map_or(Seen::Nothing, Seen::From),
        None => Seen::Nothing,
    }
}

/// Every path of the stage: who sends, from which address, to where, carrying what.
fn paths(policy: &Policy) -> Vec<(&'static str, Packet)> {
    let mut origins: Vec<(&'static str, Origin, bool)> =
        vec![("vm", Origin::Host, true), ("out", Origin::Outside, false)];
    for (name, _, v4, v6) in NODES {
        origins.push((name, Origin::Container(ip(v4)), false));
        if let Some(v6) = v6 {
            origins.push((name, Origin::Container(ip(v6)), true));
        }
    }
    let mut targets: Vec<IpAddr> = vec![ip(UPLINK), ip(OUTSIDE)];
    targets.extend(
        policy
            .networks
            .iter()
            .flat_map(|n| n.gateways.iter().copied()),
    );
    targets.extend(
        NODES
            .iter()
            .flat_map(|n| [Some(n.2), n.3])
            .flatten()
            .map(ip),
    );
    let mut all = Vec::new();
    for (name, from, speaks_v6) in origins {
        for to in &targets {
            let same_family = match from {
                Origin::Container(source) => source.is_ipv4() == to.is_ipv4(),
                _ => to.is_ipv4() || speaks_v6,
            };
            if !same_family || (from == Origin::Outside && *to == ip(OUTSIDE)) {
                continue;
            }
            let tcp = |port| Transport::Port(Protocol::Tcp, port);
            let carried = [
                Transport::Icmp,
                tcp(80),
                Transport::Port(Protocol::Udp, 53),
                tcp(8080),
                Transport::Port(Protocol::Udp, 5353),
                tcp(9000),
                tcp(8081),
            ];
            all.extend(carried.map(|transport| {
                (
                    name,
                    Packet {
                        from,
                        to: *to,
                        transport,
                    },
                )
            }));
        }
    }
    all
}

fn matrix(policy: &Policy) {
    let all: Vec<(&'static str, Packet, Seen)> = paths(policy)
        .into_iter()
        .filter_map(|(name, packet)| Some((name, packet, expected(policy, &packet)?)))
        .collect();
    // One thread per sender: a path that is closed costs a second of waiting.
    let mut by_sender: Vec<Vec<(&'static str, Packet, Seen)>> = Vec::new();
    for path in all {
        match by_sender.iter_mut().find(|group| group[0].0 == path.0) {
            Some(group) => group.push(path),
            None => by_sender.push(vec![path]),
        }
    }
    let results: Vec<Vec<(String, Seen, Seen, u32)>> = std::thread::scope(|scope| {
        let threads: Vec<_> = by_sender
            .iter()
            .map(|group| {
                scope.spawn(move || {
                    let mut lines = Vec::new();
                    for (name, packet, want) in group {
                        let mut got = probe(name, packet.to, packet.transport);
                        let mut again = 0;
                        // An answer that should come and does not is asked for twice more (a first packet can
                        // wait on neighbour discovery); an answer that should not come is never excused.
                        while *want != Seen::Nothing && got == Seen::Nothing && again < 2 {
                            again += 1;
                            got = probe(name, packet.to, packet.transport);
                        }
                        lines.push((
                            format!(
                                "{name} ({:?}) -> {} {:?}",
                                packet.from, packet.to, packet.transport
                            ),
                            want.clone(),
                            got,
                            again,
                        ));
                    }
                    lines
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let (mut total, mut wrong, mut retried) = (0, Vec::new(), 0);
    for (path, want, got, again) in results.into_iter().flatten() {
        total += 1;
        retried += again;
        let same = want == got || (got == Seen::From("any") && want != Seen::Nothing);
        println!(
            "{} {path}: the reference {want:?}, the kernel {got:?}",
            if same { "ok  " } else { "FAIL" }
        );
        if !same {
            wrong.push(path);
        }
    }
    println!(
        "{total} paths tried with real packets, {} differ, {retried} asked again",
        wrong.len()
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(total >= 60);
}

/// A counter of packets from one address arriving in a namespace: the test's own rule, in the test's own table.
fn count_from(node: &str, source: &str) {
    let rule = format!(
        "table ip probe {{\n chain in {{\n  type filter hook prerouting priority -300;\n  ip saddr {source} counter\n }}\n}}\n"
    );
    std::fs::write("/tmp/fw-probe.nft", rule).unwrap();
    must(&format!("ip netns exec fw-{node} nft -f /tmp/fw-probe.nft"));
}

fn counted(node: &str) -> u64 {
    let (_, text) = within(node, "nft list table ip probe");
    let packets = text
        .split("packets ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next());
    packets.and_then(|n| n.parse().ok()).unwrap_or(u64::MAX)
}

/// 200 or more replacements while traffic flows: an open path never closes, a closed one never opens.
fn replaced_under_traffic(base: &Policy) {
    let mut other = base.clone();
    other
        .published
        .push(published("0.0.0.0", 7777, Protocol::Tcp, "172.18.0.3", 80));
    other.networks.push(network(
        "extra",
        "br-extra",
        &["172.30.0.0/16"],
        &["172.30.0.1"],
    ));
    count_from("b1", "172.18.0.2");
    count_from("out", "10.77.0.2");
    // And a count of what was sent at the closed path, so that "none arrived" is not "none was sent".
    count_from("vm", "172.18.0.2 ip daddr 172.19.0.2");
    let _ = std::fs::remove_file("/tmp/fw-stop");
    // New flows on open paths, one after another: out through the masquerade, and in through a published port.
    let loop_of = |target: &str, answer: &str, file: &str| {
        format!(
            "ok=0; bad=0; while [ ! -e /tmp/fw-stop ]; do if [ \"$(nc -w 1 {target} </dev/null)\" = \"{answer}\" ]; then ok=$((ok+1)); else bad=$((bad+1)); fi; done; echo $ok $bad > /tmp/{file}"
        )
    };
    let spawn = |node: &str, script: String| {
        Command::new("ip")
            .args(["netns", "exec", &format!("fw-{node}"), "sh", "-c", &script])
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut flows = vec![
        spawn("a1", loop_of("1.1.1.1 80", "PONG out", "fw-open-out")),
        spawn("out", loop_of("192.168.64.2 8080", "PONG a1", "fw-open-in")),
        // One long connection through the masquerade, written to all the while.
        spawn("out", "nc -l -p 81 > /tmp/fw-stream".to_owned()),
    ];
    std::thread::sleep(Duration::from_millis(200));
    flows.push(spawn(
        "a2",
        "while [ ! -e /tmp/fw-stop ]; do echo tick; sleep 0.01; done | nc 1.1.1.1 81".to_owned(),
    ));
    // Packets on closed paths, as fast as they go. A dropped packet makes no connection-tracking entry, so
    // every one of them is judged by the rules afresh.
    flows.push(spawn(
        "a1",
        "while [ ! -e /tmp/fw-stop ]; do head -c 2000000 /dev/zero | nc -u -w 1 172.19.0.2 9; done"
            .to_owned(),
    ));
    flows.push(spawn(
        "n1",
        "while [ ! -e /tmp/fw-stop ]; do ping -c 50 -i 0.01 -W 1 1.1.1.1 >/dev/null; done"
            .to_owned(),
    ));
    std::thread::sleep(Duration::from_millis(300));
    let before = std::fs::metadata("/tmp/fw-stream").map_or(0, |m| m.len());
    // At least 200 replacements, and on until the closed path has been tried more than 1,000 times: how many packets
    // the flood gets out while 200 replacements run depends on the machine (CI's runners sent 903 once), so the count
    // is waited for, not hoped for. Bounded, so a flood that never starts still fails below rather than hanging.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut round = 0;
    while round < 200 || (counted("vm") <= 1000 && std::time::Instant::now() < deadline) {
        let answer = apply(if round % 2 == 0 { &other } else { base });
        assert_eq!(answer, "ok", "replacement {round}");
        round += 1;
    }
    // End on the base policy, as 200 rounds always did.
    if round % 2 == 1 {
        assert_eq!(apply(base), "ok", "replacement {round}");
        round += 1;
    }
    let after = std::fs::metadata("/tmp/fw-stream").map_or(0, |m| m.len());
    std::fs::write("/tmp/fw-stop", "").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    for flow in &mut flows {
        let _ = flow.kill();
        let _ = flow.wait();
    }
    let tally = |file: &str| {
        let text = std::fs::read_to_string(format!("/tmp/{file}")).unwrap_or_default();
        let mut numbers = text.split_whitespace().map(|n| n.parse::<u32>().unwrap());
        (
            numbers.next().unwrap_or(0),
            numbers.next().unwrap_or(u32::MAX),
        )
    };
    let (out_ok, out_bad) = tally("fw-open-out");
    let (in_ok, in_bad) = tally("fw-open-in");
    let (crossed, unmasked) = (counted("b1"), counted("out"));
    let sent = counted("vm");
    must("ip netns exec fw-vm nft delete table ip probe");
    println!(
        "{round} replacements under traffic: {out_ok} new connections out ({out_bad} failed), {in_ok} in through a published port ({in_bad} failed), the long connection grew from {before} to {after} bytes; of {sent} packets sent from one network at another, {crossed} arrived; {unmasked} unrewritten packets reached the outside from the network without masquerade"
    );
    assert!(
        out_ok > 20 && out_bad == 0 && in_ok > 20 && in_bad == 0,
        "an open path closed"
    );
    assert!(after > before, "the long connection stalled");
    assert!(
        sent > 1000 && sent != u64::MAX,
        "the closed path was not tried: {sent}"
    );
    assert_eq!(crossed, 0, "a closed path opened");
    assert!(
        unmasked > 0,
        "the network without masquerade leaves unrewritten"
    );
}

pub(crate) fn run() {
    strike();
    let policy = policy();
    stage(&policy);
    assert_eq!(apply(&policy), "ok");
    let listing = must("ip netns exec fw-vm nft list ruleset");
    for needed in [
        "table inet doze",
        "chain forward",
        "policy drop",
        "dnat ip to 172.18.0.2:80",
        "dnat ip6 to [fd00:19::2]:80",
        "\"br-int\"",
        "masquerade",
    ] {
        assert!(listing.contains(needed), "{needed} is not in:\n{listing}");
    }
    std::fs::write("/tmp/fw-listing", &listing).unwrap();
    must("ip netns exec fw-vm nft -c -f /tmp/fw-listing");
    if std::env::var_os("DOZE_FW_STAGE_ONLY").is_some() {
        // For looking at the stage by hand.
        std::thread::sleep(Duration::from_secs(3600));
    }
    matrix(&policy);
    replaced_under_traffic(&policy);
    // The same paths again after 200 replacements: nothing drifted.
    assert_eq!(apply(&policy), "ok");
    matrix(&policy);
    assert_eq!(
        sh(&format!(
            "ip netns exec fw-vm {} --nft-apply remove",
            crate::AGENT
        ))
        .1,
        "ok"
    );
    assert_eq!(
        must("ip netns exec fw-vm nft list tables"),
        "",
        "no table is left"
    );
    let again = sh(&format!(
        "ip netns exec fw-vm {} --nft-apply remove",
        crate::AGENT
    ))
    .1;
    assert!(
        again.contains("delete table \"doze\"") && again.contains("No such file"),
        "{again}"
    );
    strike();
}

#[test]
#[ignore = "needs root and network namespaces: run spikes/e0-containers/guest-boot/test-linux.sh firewall"]
fn firewall_rules_decide_real_packets_as_the_reference_does() {
    run();
}
