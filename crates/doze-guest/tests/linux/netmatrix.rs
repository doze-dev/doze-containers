//! The network scenarios recorded from a real Docker engine (`doze-runspec/tests/oracle/net-golden`), built
//! again through the real agent and looked at from inside the containers.
//!
//! `doze-runspec`'s own oracle test replays each scenario's steps through the network model and compares the
//! model with the recording. This test replays the same steps the same way (it compiles that test's replay
//! code), and after each step does to the agent what an engine would: makes the bridge, starts the container
//! with the plan the model gives, connects, disconnects, replaces the firewall and the DNS views. Then every
//! container is asked, with the recording's own script, what the recording's containers were asked, and the
//! answers are compared with the RECORDING: interfaces, addresses, Ethernet addresses, routes, the `/etc`
//! files, the settings, every name looked up at the real server at 127.0.0.11, and every connection tried,
//! with real packets. UDP, which was not recorded, is compared with `doze_runspec::net::allowed`.
//!
//! Where it runs: the agent is started inside a network namespace of its own (`doze-guest-nm`), which stands
//! for the engine host. Its `eth0` is one end of a veth pair and has the recorded host's own address
//! (192.168.5.1/24, default route through 192.168.5.2), so the recorded "engine host" target is a real
//! address; the other end is in the test container, which forwards and masquerades to the outside. A dnsmasq
//! Only the host's own address is let through there: a packet that leaves the agent's namespace with a
//! container's address is dropped, since beyond a real host nothing knows the way back to one. A dnsmasq
//! at 192.168.5.1 stands for the host's resolver (the recorded `resolv.conf` names that address): it knows
//! `example.com` and refuses everything else at once. Test-side tools (`ip`, `nft`, `dnsmasq`) set this up;
//! the agent runs none.

#[allow(dead_code, clippy::all, clippy::pedantic)]
#[path = "../../../doze-runspec/tests/oracle/net_compare.rs"]
mod net_compare;
#[allow(dead_code, clippy::all, clippy::pedantic)]
#[path = "../../../doze-runspec/tests/oracle/net_replay.rs"]
mod net_replay;

mod checks;
mod drive;
mod names;
mod probe;

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::Agent;

/// Whether the agent's `firewall` request does anything. Set to `false`, the differences that only a firewall
/// can remove (see [`needs_firewall`]) are listed as pending and do not fail the test: for running against an
/// agent whose rules are being worked on.
const FIREWALL_IS_ON: bool = true;

/// Differences from the recording that are left: scenario-name prefix, part of the path, and why.
const LEFT: &[(&str, &str, &str)] = &[(
    "subnet-overlaps-host-route",
    "reach[",
    "a network given the host's own subnet: under Docker neither the host nor the bridge then answers from inside it; here, where the stand-in host's own route has the recorded metric (200) and the bridge's has none, both do. The model allows what the rules allow (doze-runspec leaves the same two verdicts), and `route_collisions` is what warns of this",
)];

/// Recorded verdicts that are not the guest's to give: scenario-name prefix, part of the path, and whose they
/// are. They are counted apart and are no difference of the agent's.
const NOT_THE_GUESTS: &[(&str, &str, &str)] = &[(
    "ports-",
    "reach[published-on-loopback/",
    "a published port reached at 127.0.0.1 ON THE ENGINE HOST (`-p 127.0.0.1:P:p`, or any published port asked for at the host's own loopback). With Doze on macOS the engine host is the Mac: the engine listens on the Mac's loopback itself and carries each connection into the container with `dial`. Inside the VM nobody is on the loopback to ask (the agent is the only process there), so the guest needs no rule and has none.",
)];

/// Scenarios that are not replayed, and why.
const SKIPPED: &[(&str, &str)] = &[];

/// The agent's network namespace.
pub(crate) const NAMESPACE: &str = "doze-guest-nm";

/// One difference.
#[derive(Debug, Clone)]
pub(crate) struct Diff {
    pub(crate) path: String,
    pub(crate) recorded: String,
    pub(crate) ours: String,
}

/// What was compared for one scenario and what differed. (The name and the `same` method are what the
/// oracle's replay code expects of its caller.)
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) case: String,
    pub(crate) compared: usize,
    pub(crate) lookups: usize,
    pub(crate) verdicts: usize,
    pub(crate) udp: usize,
    pub(crate) diffs: Vec<Diff>,
}

impl Report {
    pub(crate) fn same<T: PartialEq + Debug + ?Sized>(&mut self, path: &str, docker: &T, ours: &T) {
        self.compared += 1;
        let differs = docker != ours;
        let mark = if differs { "   <== DIFFERS" } else { "" };
        println!(
            "{}: {path}: recorded {docker:?} | ours {ours:?}{mark}",
            self.case
        );
        if differs {
            self.diffs.push(Diff {
                path: path.to_owned(),
                recorded: format!("{docker:?}"),
                ours: format!("{ours:?}"),
            });
        }
    }
}

pub(crate) fn strings(value: &Value) -> Vec<String> {
    let list = value.as_array().cloned().unwrap_or_default();
    list.iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

pub(crate) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn load(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// Runs a test-side command and gives what it printed; panics if it failed.
pub(crate) fn sh(script: &str) -> String {
    let out = Command::new("sh").arg("-c").arg(script).output().unwrap();
    assert!(
        out.status.success(),
        "{script}\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The stand-in for the engine host: the namespace, its uplink, the resolver, and the way out.
fn set_up(engine: &Value) -> bool {
    let host = text(&engine["host_address"]);
    let gateway = strings(&engine["host_gateway"]).first().cloned().unwrap();
    // The recorded host's routes have metric 200; a bridge's own have none, and so win where they overlap.
    let host_net = "192.168.5.0/24";
    // The package index is fetched from the network, which fails now and then ("DNS: transient error"):
    // test-linux.sh installs these when the container starts, and here they are only made sure of, trying
    // again a few times.
    sh(
        "for try in 1 2 3 4 5 6; do apk add -q iproute2 nftables dnsmasq >/dev/null 2>&1 && exit 0; sleep 5; done; apk add iproute2 nftables dnsmasq",
    );
    sh(&format!(
        "ip netns del {NAMESPACE} 2>/dev/null; ip link del dzg-nm0 2>/dev/null; set -e; ip netns add {NAMESPACE}
         ip link add dzg-nm0 type veth peer name eth0 netns {NAMESPACE}
         ip addr add {gateway}/24 dev dzg-nm0; ip link set dzg-nm0 up
         ip netns exec {NAMESPACE} sh -ec 'ip link set lo up; ip addr add {host}/24 dev eth0 noprefixroute; ip link set eth0 up; ip route add {host_net} dev eth0 src {host} metric 200; ip route add default via {gateway} metric 200'
         echo 1 > /proc/sys/net/ipv4/ip_forward
         nft delete table ip dozeguesttest 2>/dev/null || true
         nft add table ip dozeguesttest
         nft 'add chain ip dozeguesttest post {{ type nat hook postrouting priority 100 ; }}'
         nft add rule ip dozeguesttest post ip saddr {host}/24 oifname != dzg-nm0 masquerade
         nft 'add chain ip dozeguesttest through {{ type filter hook forward priority 0 ; }}'
         nft add rule ip dozeguesttest through iifname dzg-nm0 ip saddr != {host}/24 drop
         ip netns exec {NAMESPACE} dnsmasq --no-resolv --no-hosts --bind-interfaces --listen-address={host} --address=/example.com/192.0.2.80"
    ));
    let outside = Command::new("sh").arg("-c").arg(format!("ip netns exec {NAMESPACE} ping -c 1 -W 2 1.1.1.1 >/dev/null 2>&1 && ip netns exec {NAMESPACE} nc -w 2 1.1.1.1 53 </dev/null")).status().unwrap();
    outside.success()
}

/// What exists in the agent's namespace and how many descriptors the agent holds: the same before the first
/// scenario and after every one, or something was left behind.
/// The same, given a moment: the kernel takes a dead container's namespace (and with it the far end of each
/// veth pair, and so the near end) apart a little after the last process is gone.
fn settled(agent: &Agent, wanted: &(String, usize)) -> (String, usize) {
    let mut now = leftovers(agent);
    for _ in 0..300 {
        if now == *wanted {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        now = leftovers(agent);
    }
    now
}

fn leftovers(agent: &Agent) -> (String, usize) {
    let links = sh(&format!(
        "ip netns exec {NAMESPACE} ip -o link | awk -F': ' '{{print $2}}' | sort | tr '\\n' ' '"
    ));
    let descriptors = std::fs::read_dir(format!("/proc/{}/fd", agent.pid()))
        .unwrap()
        .count();
    (links.trim().to_owned(), descriptors)
}

/// Whether a difference is one only the firewall can remove: a path that should be closed and is open
/// (isolation between networks, an internal network, the outside without masquerade), or a road that needs
/// address translation (a published port, the outside).
fn needs_firewall(diff: &Diff) -> bool {
    let reach = diff.path.contains(".reach[") || diff.path.contains(".udp[");
    let open_but_closed = diff.recorded.contains("false") && diff.ours.contains("true");
    let translated = diff.path.contains("[published-") || diff.path.contains("[outside]");
    // A resolver outside (`--dns 1.1.1.1`) asked from a container that has no way out yet.
    let outside = !diff.recorded.contains("192.168.5.1") && !diff.recorded.contains("127.0.0.11");
    let resolver_outside =
        diff.path.contains(".server[") && diff.ours.contains("nobody answered") && outside;
    resolver_outside || reach && (open_but_closed || translated)
}

#[derive(Default)]
struct Totals {
    replayed: usize,
    looked_into: usize,
    skipped: Vec<(String, String)>,
    compared: usize,
    lookups: usize,
    verdicts: usize,
    udp: usize,
    left: Vec<String>,
    not_ours: usize,
    pending: Vec<String>,
    failed: Vec<String>,
}

fn classify(report: Report, totals: &mut Totals, used: &mut [bool]) {
    totals.compared += report.compared;
    totals.lookups += report.lookups;
    totals.verdicts += report.verdicts;
    totals.udp += report.udp;
    for diff in report.diffs {
        let shown = format!(
            "{}: {}\n    recorded: {}\n    ours:     {}",
            report.case, diff.path, diff.recorded, diff.ours
        );
        if NOT_THE_GUESTS
            .iter()
            .any(|(case, at, _)| report.case.starts_with(case) && diff.path.contains(at))
        {
            totals.not_ours += 1;
            continue;
        }
        let left = LEFT
            .iter()
            .position(|(case, at, _)| report.case.starts_with(case) && diff.path.contains(at));
        match left {
            Some(at) => {
                used[at] = true;
                totals.left.push(shown);
            }
            None if !FIREWALL_IS_ON && needs_firewall(&diff) => totals.pending.push(shown),
            None => totals.failed.push(shown),
        }
    }
}

fn summary(totals: &Totals, outside: bool) {
    println!("\n==== the recorded scenarios through the real agent ====");
    println!(
        "{} scenarios replayed ({} with containers looked into), {} skipped; {} fields compared, of them {} lookups and {} recorded reachability verdicts; {} UDP paths against `allowed`",
        totals.replayed,
        totals.looked_into,
        totals.skipped.len(),
        totals.compared,
        totals.lookups,
        totals.verdicts,
        totals.udp
    );
    println!(
        "the outside (1.1.1.1) {} from the test container",
        if outside {
            "is reachable"
        } else {
            "is NOT reachable: the recorded `outside` targets were not tried"
        }
    );
    for (case, why) in &totals.skipped {
        println!("SKIPPED {case}: {why}");
    }
    let mut by_case: BTreeMap<&str, usize> = BTreeMap::new();
    for shown in &totals.pending {
        *by_case
            .entry(shown.split(':').next().unwrap_or(""))
            .or_default() += 1;
    }
    for (case, at, why) in NOT_THE_GUESTS {
        println!(
            "not the guest's to give: {} recorded verdicts ({case} {at}): {why}",
            totals.not_ours
        );
    }
    println!("LEFT on purpose: {} differences", totals.left.len());
    for (case, at, why) in LEFT {
        println!("  {case} {at}: {why}");
    }
    for shown in &totals.left {
        println!("  {shown}");
    }
    println!(
        "PENDING-FIREWALL (FIREWALL_IS_ON = {FIREWALL_IS_ON}): {} differences in {} scenarios: {by_case:?}",
        totals.pending.len(),
        by_case.len()
    );
    for shown in &totals.pending {
        println!("  {shown}");
    }
    println!("NOT ACCOUNTED FOR: {}", totals.failed.len());
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_recorded_network_scenarios_hold_in_real_containers() {
    let golden = PathBuf::from(
        std::env::var("DOZE_NET_GOLDEN").expect("DOZE_NET_GOLDEN (run guest-boot/test-linux.sh)"),
    );
    let only = std::env::var("DOZE_NET_ONLY").unwrap_or_default();
    let engine = load(&golden.join("_engine.json"));
    let outside = set_up(&engine);
    // Writable layers in memory: nothing here is about the disk, and the test's ext4 loop device is shared
    // by every test container running on the engine at the moment.
    let data = PathBuf::from("/run/doze-guest-test/netmatrix-data");
    std::fs::create_dir_all(&data).unwrap();
    let wrapper = ["nsenter", &format!("--net=/run/netns/{NAMESPACE}")];
    let mut agent = Agent::start_wrapped("netmatrix", &data, &wrapper, &["--uplink", "eth0"]);
    agent.client.patience = std::time::Duration::from_secs(120);
    let before = leftovers(&agent);
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&golden)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    let (mut totals, mut used) = (Totals::default(), vec![false; LEFT.len()]);
    for path in paths {
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        if name.starts_with('_') || !only.split(',').any(|part| name.contains(part)) {
            continue;
        }
        if let Some((_, why)) = SKIPPED.iter().find(|(case, _)| name.starts_with(case)) {
            totals.skipped.push((name, (*why).to_owned()));
            continue;
        }
        let case = load(&path);
        let (mut report, looked) = drive::scenario(&mut agent, &case, &engine, outside);
        report.same(
            "nothing left behind (interfaces of the agent's namespace, the agent's descriptors)",
            &before,
            &settled(&agent, &before),
        );
        totals.replayed += 1;
        totals.looked_into += usize::from(looked);
        classify(report, &mut totals, &mut used);
    }
    agent.shutdown();
    summary(&totals, outside);
    if only.is_empty() {
        for (entry, used) in LEFT.iter().zip(&used) {
            assert!(
                used,
                "LEFT entry {entry:?} matches nothing any more: remove it"
            );
        }
        assert!(
            totals.replayed + totals.skipped.len() >= 100,
            "only {} recordings found",
            totals.replayed
        );
    }
    assert!(totals.failed.is_empty(), "\n{}\n", totals.failed.join("\n"));
}
