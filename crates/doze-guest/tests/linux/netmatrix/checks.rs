//! What the containers say, against what the recording's containers said.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use doze_containers_proto::StreamTicket;
use doze_runspec::net::{Namespace, NetPlan, Origin, Packet, Transport, Verdict, allowed};
use doze_runspec::{ContainerRequest, NetworkMode, Protocol};
use serde_json::Value;

use super::drive::{HOST_VIEW, Stage};
use super::names::lookups;
use super::net_compare::Scene;
use super::net_replay::Box;
use super::probe::{self, Questions, Target};
use super::{Report, strings, text};
use crate::request;

/// The UDP port every container answers on (its NTP server).
const UDP_PORT: u16 = 123;

/// Where a recorded label points: the address and the TCP port tried there (0 for none). As the oracle's.
fn target(scene: &Scene<'_>, label: &str) -> Option<(IpAddr, u16)> {
    let parts: Vec<&str> = label.split('/').collect();
    let address_of = |container: &str, network: &str, v6: bool| {
        let id = &scene.world.boxes.get(container)?.id;
        let endpoint = scene
            .world
            .state
            .endpoints
            .iter()
            .find(|e| e.container == *id && e.network == network)?;
        if v6 { endpoint.ipv6 } else { endpoint.ipv4 }
    };
    let host_port = |road: &str| {
        let container = road.split(':').next()?;
        text(&scene.case["containers"][container]["Ports"]["8080/tcp"][0]["HostPort"])
            .parse()
            .ok()
    };
    let gateway = |network: &str| Some(scene.world.state.network(network)?.ipv4.as_ref()?.gateway);
    let host: IpAddr = text(&scene.engine["host_address"]).parse().ok()?;
    match parts.as_slice() {
        ["engine-host"] => Some((host, 0)),
        ["outside"] => Some(("1.1.1.1".parse().ok()?, 53)),
        ["gateway", network] => Some((gateway(network)?, 0)),
        ["published-via-engine-host", road, _] => Some((host, host_port(road)?)),
        ["published-on-loopback", road] => Some(("127.0.0.1".parse().ok()?, host_port(road)?)),
        ["published-via-own-gateway", network, road, _] => {
            Some((gateway(network)?, host_port(road)?))
        }
        [container, network, family] => {
            Some((address_of(container, network, *family == "v6")?, 8080))
        }
        _ => None,
    }
}

fn direct(label: &str) -> bool {
    label.split('/').count() == 3 && !label.starts_with("published")
}

/// The questions for one container, from what its recording was asked.
fn questions(
    stage: &Stage<'_>,
    recorded: &Value,
    reach: &Value,
    report: &mut Report,
    who: &str,
) -> Questions {
    let scene = stage.scene();
    let mut asked = Questions {
        sysctls: recorded["sysctls"]
            .as_object()
            .map(|all| all.keys().cloned().collect())
            .unwrap_or_default(),
        lookups: recorded["lookups"]
            .as_object()
            .map(|all| all.keys().cloned().collect())
            .unwrap_or_default(),
        targets: Vec::new(),
    };
    for (label, outcome) in reach.as_object().into_iter().flatten() {
        if label == "outside" && !stage.outside {
            continue;
        }
        match target(&scene, label) {
            Some((address, port)) => asked.targets.push(Target {
                label: label.clone(),
                address: address.to_string(),
                port: if outcome["tcp"].is_boolean() { port } else { 0 },
                udp: direct(label),
            }),
            None => report.same(&format!("{who}.reach[{label}]"), "a target", "unknown"),
        }
    }
    asked
}

fn interfaces(
    recorded: &Value,
    sections: &BTreeMap<String, String>,
    name: &str,
    report: &mut Report,
) {
    let links = recorded["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| text(&l["name"]) != "lo");
    let shown = |name: &str, mtu: &str, mac: &str, global: &[&str]| {
        format!("{name} mtu {mtu} {mac} {}", global.join(" "))
    };
    let docker: Vec<String> = links
        .map(|l| {
            let addresses = l["addresses"].as_array().unwrap().iter();
            let global: Vec<&str> = addresses
                .filter(|a| text(&a["scope"]) == "global")
                .map(|a| text(&a["address"]))
                .collect();
            shown(
                text(&l["name"]),
                &l["mtu"].to_string(),
                text(&l["mac"]),
                &global,
            )
        })
        .collect();
    let seen = probe::links(sections.get("addr").map_or("", String::as_str));
    let ours: Vec<String> = seen
        .iter()
        .filter(|l| l.name != "lo")
        .map(|l| {
            let global: Vec<&str> = l
                .addresses
                .iter()
                .filter(|(_, scope)| scope == "global")
                .map(|(a, _)| a.as_str())
                .collect();
            shown(&l.name, &l.mtu, &l.mac, &global)
        })
        .collect();
    let set = |list: &[String]| list.iter().cloned().collect::<BTreeSet<String>>();
    report.same(&format!("{name}.interfaces"), &set(&docker), &set(&ours));
    let names = |list: &[String]| {
        list.iter()
            .map(|l| l.split(' ').next().unwrap_or("").to_owned())
            .collect::<Vec<_>>()
    };
    report.same(
        &format!("{name}.interface order"),
        &names(&docker),
        &names(&ours),
    );
}

fn routes(recorded: &Value, sections: &BTreeMap<String, String>, name: &str, report: &mut Report) {
    let normal = |all: Vec<String>| -> BTreeSet<String> {
        let kept = all.into_iter().filter(|r| {
            !r.trim().is_empty() && !r.starts_with("fe80") && !r.starts_with("multicast")
        });
        kept.map(|r| {
            r.split_whitespace()
                .take_while(|w| !matches!(*w, "scope" | "metric" | "src" | "proto"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
    };
    let docker = normal(
        strings(&recorded["routes"])
            .into_iter()
            .chain(strings(&recorded["routes6"]))
            .collect(),
    );
    let lines = |key: &str| {
        sections
            .get(key)
            .map_or("", String::as_str)
            .lines()
            .map(|l| l.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let ours = normal(lines("route").into_iter().chain(lines("route6")).collect());
    report.same(&format!("{name}.routes"), &docker, &ours);
}

fn directives(file: &str) -> Vec<String> {
    file.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn files(recorded: &Value, sections: &BTreeMap<String, String>, name: &str, report: &mut Report) {
    let ours = |key: &str| format!("{}\n", sections.get(key).map_or("", String::as_str));
    report.same(
        &format!("{name}.etc_hosts"),
        text(&recorded["etc_hosts"]),
        ours("hosts").as_str(),
    );
    report.same(
        &format!("{name}.etc_resolv_conf"),
        &directives(text(&recorded["etc_resolv_conf"])),
        &directives(&ours("resolv")),
    );
    report.same(
        &format!("{name}.etc_hostname"),
        text(&recorded["etc_hostname"]),
        ours("hostname").as_str(),
    );
    let hostname = recorded["names"][0].as_str().unwrap_or("");
    report.same(
        &format!("{name}.hostname"),
        hostname,
        sections.get("names").map_or("", String::as_str),
    );
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    for (key, seen) in recorded["sysctls"].as_object().into_iter().flatten() {
        let mine = sections
            .get(&format!("sysctl:{key}"))
            .map_or("", String::as_str);
        report.same(
            &format!("{name}.sysctl[{key}]"),
            words(text(seen)).as_str(),
            words(mine).as_str(),
        );
    }
}

/// What the recording's verdict means the firewall decided, for a packet the model can also judge: as the
/// oracle's `expect`, for UDP to the port every container answers on.
fn udp_expected(verdict: Verdict) -> bool {
    match verdict {
        Verdict::Drop | Verdict::ToHost => false,
        Verdict::ToContainer(_, port) => port == UDP_PORT,
        Verdict::ToOutside { masquerade } => masquerade,
    }
}

fn reach(
    stage: &Stage<'_>,
    who: &str,
    made: Option<&Box>,
    recorded: &Value,
    sections: &BTreeMap<String, String>,
    report: &mut Report,
) {
    let scene = stage.scene();
    let rules = stage.rules();
    let owner = made.map(|m| scene.owner(m));
    let got = |kind: &str, label: &str| {
        sections
            .get(&format!("{kind}:{label}"))
            .map(|v| v.trim() == "0")
    };
    for (label, outcome) in recorded.as_object().into_iter().flatten() {
        if label == "outside" && !stage.outside {
            continue;
        }
        for (kind, seen) in outcome.as_object().unwrap() {
            let ours = got(kind, label);
            report.same(
                &format!("{who}.reach[{label}].{kind}"),
                &seen.as_bool(),
                &ours,
            );
            report.verdicts += 1;
        }
        let (Some(ours), Some((to, _))) = (got("udp", label), target(&scene, label)) else {
            continue;
        };
        let from = match owner {
            None => Some(Origin::Host),
            Some(m) if m.mode == NetworkMode::Host => Some(Origin::Host),
            Some(m) => scene.world.source_for(&m.id, to).map(Origin::Container),
        };
        let packet = |from| Packet {
            from,
            to,
            transport: Transport::Port(Protocol::Udp, UDP_PORT),
        };
        let wanted = from.is_some_and(|from| udp_expected(allowed(&rules, &packet(from))));
        report.same(&format!("{who}.udp[{label}]"), &wanted, &ours);
        report.udp += 1;
    }
}

fn inside(stage: &Stage<'_>, name: &str, made: &Box, output: &str, report: &mut Report) {
    let sections = probe::sections(output);
    let scene = stage.scene();
    let recorded = &scene.case["probes"][name];
    if scene.owner(made).mode != NetworkMode::Host {
        interfaces(recorded, &sections, name, report);
        routes(recorded, &sections, name, report);
        files(recorded, &sections, name, report);
    }
    lookups(stage, name, made, &sections, report);
    reach(
        stage,
        name,
        Some(made),
        &recorded["reach"],
        &sections,
        report,
    );
}

/// The engine host's own view: a container in the agent's namespace asks what the recording's host was asked.
fn host_view(stage: &mut Stage<'_>, report: &mut Report) {
    let recorded = stage.case["from_engine_host"].clone();
    if recorded.as_object().is_none_or(serde_json::Map::is_empty) {
        return;
    }
    let asked = questions(stage, &Value::Null, &recorded, report, "engine-host");
    let request = ContainerRequest {
        network_mode: NetworkMode::Host,
        ..request(&probe::script(&asked))
    };
    let net = NetPlan {
        namespace: Namespace::Host,
        ..NetPlan::default()
    };
    let plan = stage.agent.spec(HOST_VIEW, &request).with_net(net);
    stage.agent.prepare(HOST_VIEW);
    let stdio = stage.agent.ticket();
    stage
        .agent
        .client
        .start(HOST_VIEW, plan, &stdio)
        .unwrap_or_else(|f| panic!("the host's view: {}", f.message));
    let (_, output, _) = stage.agent.wait(&stdio);
    stage.agent.release(HOST_VIEW);
    reach(
        stage,
        "engine-host",
        None,
        &recorded,
        &probe::sections(&output),
        report,
    );
}

/// Asks every running container that the recording looked into, all at once, and compares. Says whether any
/// was asked.
pub(crate) fn all(stage: &mut Stage<'_>, report: &mut Report) -> bool {
    let names: Vec<String> = stage
        .running
        .keys()
        .filter(|name| stage.case["probes"][name.as_str()].is_object())
        .cloned()
        .collect();
    let mut asked: Vec<(String, StreamTicket)> = Vec::new();
    for name in &names {
        let recorded = stage.case["probes"][name.as_str()].clone();
        let script = probe::script(&questions(
            stage,
            &recorded,
            &recorded["reach"],
            report,
            name,
        ));
        match stage.agent.exec(name, &request(&script)) {
            Ok(stdio) => asked.push((name.clone(), stdio)),
            Err(fault) => report.same(&format!("{name}: asked"), "yes", fault.message.as_str()),
        }
    }
    for (name, stdio) in &asked {
        let (_, output, _) = stage.agent.wait(stdio);
        let made = stage.world.boxes[name].clone();
        inside(stage, name, &made, &output, report);
    }
    host_view(stage, report);
    !asked.is_empty()
}
