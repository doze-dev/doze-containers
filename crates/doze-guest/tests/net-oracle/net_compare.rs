//! A replayed scenario against its recording: the engine's own view, each container's view from inside, every
//! name looked up and every connection tried.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use doze_runspec::net::{NetInputs, NetPlan, net_plan};
use doze_runspec::{DnsOverrides, NetworkMode};
use serde_json::Value;

use super::net_replay::{Box, World};
use super::{Report, strings, text};

pub(crate) struct Scene<'a> {
    pub(crate) case: &'a Value,
    pub(crate) engine: &'a Value,
    pub(crate) world: &'a World,
}

impl Scene<'_> {
    pub(crate) fn plan(&self, made: &Box) -> NetPlan {
        let short: String = made.id.chars().take(12).collect();
        let host_name = text(&self.engine["host_hostname"]);
        let hostname = match (&made.mode, made.hostname.is_empty()) {
            (_, false) => made.hostname.as_str(),
            (NetworkMode::Host, true) => host_name,
            _ => short.as_str(),
        };
        let gateway: Vec<IpAddr> = strings(&self.engine["host_gateway"])
            .iter()
            .map(|g| g.parse().unwrap())
            .collect();
        net_plan(NetInputs {
            state: &self.world.state,
            container: &made.id,
            mode: &made.mode,
            hostname,
            domainname: &made.domainname,
            extra_hosts: &made.extra_hosts,
            dns: DnsOverrides {
                servers: &made.dns,
                search: &made.dns_search,
                options: &made.dns_options,
            },
            host_resolv_conf: text(&self.engine["host_resolv_conf"]).as_bytes(),
            host_gateway: &gateway,
        })
        .unwrap()
    }

    /// The container whose namespace `made` lives in: itself, or the one it joined.
    pub(crate) fn owner<'b>(&'b self, made: &'b Box) -> &'b Box {
        match &made.mode {
            NetworkMode::Container(other) => self.world.boxes.get(other).unwrap_or(made),
            _ => made,
        }
    }

    pub(crate) fn known_addresses(&self) -> BTreeSet<String> {
        self.world
            .state
            .endpoints
            .iter()
            .flat_map(|e| e.addresses())
            .map(|a| a.to_string())
            .collect()
    }
}

pub(crate) fn networks(scene: &Scene<'_>, report: &mut Report) {
    for (name, recorded) in scene.case["networks"].as_object().unwrap() {
        let Some(ours) = scene.world.state.network(name) else {
            report.same(&format!("network[{name}]"), "exists", "missing");
            continue;
        };
        let shown = |config: &Value| {
            let field = |key: &str| text(&config[key]).to_owned();
            format!(
                "{} gw={} range={} aux={}",
                field("Subnet"),
                field("Gateway"),
                field("IPRange"),
                config["AuxiliaryAddresses"]
            )
        };
        let docker: Vec<String> = recorded["IPAM"]
            .as_array()
            .unwrap()
            .iter()
            .map(shown)
            .collect();
        let mine: Vec<String> = ours
            .subnets()
            .map(|s| {
                let aux: BTreeMap<&String, String> = s
                    .aux_addresses
                    .iter()
                    .map(|(k, v)| (k, v.to_string()))
                    .collect();
                let aux = if aux.is_empty() {
                    Value::Null
                } else {
                    serde_json::to_value(aux).unwrap()
                };
                format!(
                    "{} gw={} range={} aux={aux}",
                    s.subnet,
                    s.gateway,
                    s.ip_range.map(|r| r.to_string()).unwrap_or_default()
                )
            })
            .collect();
        report.same(&format!("network[{name}].ipam"), &docker, &mine);
        report.same(
            &format!("network[{name}].internal"),
            &recorded["Internal"].as_bool().unwrap(),
            &ours.internal,
        );
        report.same(
            &format!("network[{name}].ipv6"),
            &recorded["EnableIPv6"].as_bool().unwrap(),
            &ours.enable_ipv6,
        );
        let options: BTreeMap<String, String> =
            serde_json::from_value(recorded["Options"].clone()).unwrap_or_default();
        report.same(&format!("network[{name}].options"), &options, &ours.options);
        let routes = &scene.world.host_routes;
        let collides = !doze_runspec::net::route_collisions(ours, routes).is_empty();
        let expected = text(&scene.case["name"]).contains("overlaps-host-route");
        report.same(
            &format!("network[{name}].collides_with_a_host_route"),
            &expected,
            &collides,
        );
    }
}

/// What `docker inspect` says of a container's attachments and bound ports.
pub(crate) fn engine_view(scene: &Scene<'_>, name: &str, made: &Box, report: &mut Report) {
    let recorded = &scene.case["containers"][name];
    let own = scene.world.state.endpoints_of(&made.id);
    for (network, settings) in recorded["Networks"].as_object().unwrap() {
        let at = format!("{name}.inspect[{network}]");
        let Some(endpoint) = own.iter().find(|e| e.network == *network) else {
            report.same(&format!("{at}.address"), text(&settings["IPAddress"]), "");
            continue;
        };
        let shown = |address: Option<IpAddr>| address.map(|a| a.to_string()).unwrap_or_default();
        report.same(
            &format!("{at}.address"),
            text(&settings["IPAddress"]),
            shown(endpoint.ipv4).as_str(),
        );
        report.same(
            &format!("{at}.address6"),
            text(&settings["GlobalIPv6Address"]),
            shown(endpoint.ipv6).as_str(),
        );
        report.same(
            &format!("{at}.mac"),
            text(&settings["MacAddress"]),
            endpoint.mac.to_string().as_str(),
        );
        report.same(
            &format!("{at}.gw_priority"),
            &settings["GwPriority"].as_i64().unwrap_or(0),
            &endpoint.gw_priority,
        );
        let net = scene.world.state.network(network).unwrap();
        let gateway = |subnet: Option<&doze_runspec::net::Subnet>| match subnet {
            Some(s) if !net.internal => s.gateway.to_string(),
            _ => String::new(),
        };
        report.same(
            &format!("{at}.gateway"),
            text(&settings["Gateway"]),
            gateway(net.ipv4.as_ref()).as_str(),
        );
        let gateway6 = if endpoint.ipv6.is_some() {
            gateway(net.ipv6.as_ref())
        } else {
            String::new()
        };
        report.same(
            &format!("{at}.gateway6"),
            text(&settings["IPv6Gateway"]),
            gateway6.as_str(),
        );
        if !net.is_default_bridge() {
            let mut names: BTreeSet<String> = [
                endpoint.container_name.clone(),
                made.id.chars().take(12).collect(),
            ]
            .into();
            names.extend(endpoint.aliases.iter().cloned());
            names.extend((!endpoint.hostname.is_empty()).then(|| endpoint.hostname.clone()));
            let docker: BTreeSet<String> = strings(&settings["DNSNames"]).into_iter().collect();
            report.same(&format!("{at}.dns_names"), &docker, &names);
        }
    }
    published(scene, name, made, report);
}

/// The host ports the engine bound for a container.
fn published(scene: &Scene<'_>, name: &str, made: &Box, report: &mut Report) {
    let recorded = &scene.case["containers"][name];
    let mut docker = BTreeSet::new();
    for (key, bindings) in recorded["Ports"].as_object().into_iter().flatten() {
        for binding in bindings.as_array().into_iter().flatten() {
            docker.insert(format!(
                "{key} {}:{}",
                text(&binding["HostIp"]),
                text(&binding["HostPort"])
            ));
        }
    }
    let bound = scene
        .world
        .state
        .published
        .iter()
        .filter(|p| p.container == made.id);
    let ours: BTreeSet<String> = bound
        .map(|p| {
            format!(
                "{}/{} {}:{}",
                p.container_port,
                p.protocol.as_str(),
                p.host_ip,
                p.host_port
            )
        })
        .collect();
    report.same(&format!("{name}.published"), &docker, &ours);
}

fn directives(file: &str) -> Vec<String> {
    let kept = file
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'));
    kept.map(str::to_owned).collect()
}

/// What the container sees from inside: interfaces, routes, files, sysctls.
pub(crate) fn inside_view(scene: &Scene<'_>, name: &str, made: &Box, report: &mut Report) {
    let probe = &scene.case["probes"][name];
    let plan = scene.plan(scene.owner(made));
    if made.mode == NetworkMode::Host {
        // The host's namespace is the host's: there is nothing of the plan's to find in it.
        report.same(
            &format!("{name}.namespace"),
            "Host",
            format!("{:?}", plan.namespace).as_str(),
        );
        return;
    }
    let links = probe["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| text(&l["name"]) != "lo");
    let docker: BTreeSet<String> = links
        .map(|l| {
            let addresses = l["addresses"].as_array().unwrap().iter();
            let global: Vec<&str> = addresses
                .filter(|a| text(&a["scope"]) == "global")
                .map(|a| text(&a["address"]))
                .collect();
            format!(
                "{} mtu {} {} {}",
                text(&l["name"]),
                l["mtu"],
                text(&l["mac"]),
                global.join(" ")
            )
        })
        .collect();
    let ours: BTreeSet<String> = plan
        .interfaces
        .iter()
        .map(|i| {
            let addresses: Vec<String> = i.addresses.iter().map(ToString::to_string).collect();
            format!("{} mtu {} {} {}", i.name, i.mtu, i.mac, addresses.join(" "))
        })
        .collect();
    report.same(&format!("{name}.interfaces"), &docker, &ours);
    routes(probe, &plan, name, report);
    files(probe, &plan, name, report);
}

fn routes(probe: &Value, plan: &NetPlan, name: &str, report: &mut Report) {
    let recorded_routes = strings(&probe["routes"])
        .into_iter()
        .chain(strings(&probe["routes6"]));
    let docker: BTreeSet<String> = recorded_routes
        .filter(|r| !r.starts_with("fe80") && !r.starts_with("multicast"))
        .map(|r| {
            r.split_whitespace()
                .take_while(|w| *w != "scope" && *w != "metric" && *w != "src")
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let mut ours: BTreeSet<String> = plan
        .routes
        .iter()
        .map(|r| format!("default via {} dev {}", r.gateway, r.interface))
        .collect();
    for interface in &plan.interfaces {
        ours.extend(
            interface
                .addresses
                .iter()
                .map(|a| format!("{} dev {}", a.network(), interface.name)),
        );
    }
    report.same(&format!("{name}.routes"), &docker, &ours);
}

fn files(probe: &Value, plan: &NetPlan, name: &str, report: &mut Report) {
    report.same(
        &format!("{name}.etc_hosts"),
        text(&probe["etc_hosts"]),
        plan.hosts.as_deref().unwrap_or(""),
    );
    let resolv = directives(plan.resolv_conf.as_deref().unwrap_or(""));
    report.same(
        &format!("{name}.etc_resolv_conf"),
        &directives(text(&probe["etc_resolv_conf"])),
        &resolv,
    );
    for (key, value) in &plan.sysctls {
        let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(seen) = probe["sysctls"][key].as_str() {
            report.same(
                &format!("{name}.sysctl[{key}]"),
                words(seen).as_str(),
                words(value).as_str(),
            );
        }
    }
    let wanted = if plan.sysctls.contains_key("net.ipv6.conf.eth0.disable_ipv6") {
        "1"
    } else {
        "0"
    };
    if let Some(seen) = probe["sysctls"]["net.ipv6.conf.eth0.disable_ipv6"]
        .as_str()
        .filter(|s| s.len() == 1)
    {
        report.same(&format!("{name}.sysctl[eth0.disable_ipv6]"), seen, wanted);
    }
}
