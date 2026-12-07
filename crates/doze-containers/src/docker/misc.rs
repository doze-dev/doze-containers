//! Volumes, and networks in name.

use std::collections::BTreeMap;

use doze_dockerapi::body::{
    NetworkConnectRequest, NetworkCreateRequest, NetworkDisconnectRequest, VolumeCreateRequest,
};
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use doze_runspec::net::{Endpoint, Network, NetworkRequest};
use serde_json::{Value, json};

use super::{Exchange, api_error, not_yet};
use crate::state::{NetworkRecord, VolumeRecord};
use crate::util::rfc3339_ms;

pub(super) fn volume_json(volume: &VolumeRecord, usage: Option<(usize, Option<u64>)>) -> Value {
    let mut out = json!({
        "CreatedAt": rfc3339_ms(volume.created_ms), "Driver": "local", "Labels": volume.labels,
        "Mountpoint": format!("/var/lib/docker/volumes/{}/_data", volume.name), "Name": volume.name,
        "Options": volume.options, "Scope": "local",
    });
    if let (Some((users, bytes)), Some(object)) = (usage, out.as_object_mut()) {
        let size = bytes.and_then(|b| i64::try_from(b).ok()).unwrap_or(-1);
        object.insert(
            "UsageData".into(),
            json!({ "Size": size, "RefCount": users }),
        );
    }
    out
}

/// The networks every Docker engine has besides `bridge`: there in name, with nothing to make for them.
fn fixed_json(network: &NetworkRecord) -> Value {
    json!({
        "Name": network.name, "Id": network.id, "Created": rfc3339_ms(network.created_ms), "Scope": "local", "Driver": network.driver,
        "EnableIPv4": false, "EnableIPv6": false, "IPAM": { "Driver": "default", "Options": null, "Config": [] },
        "Internal": false, "Attachable": false, "Ingress": false, "ConfigFrom": { "Network": "" }, "ConfigOnly": false,
        "Containers": {}, "Options": {}, "Labels": {},
    })
}

fn network_json(network: &Network, created_ms: u64, on: &[Endpoint]) -> Value {
    let prefix =
        |subnet: Option<&doze_runspec::net::Subnet>| subnet.map_or(0, |s| s.subnet.prefix());
    let config: Vec<Value> = network
        .subnets()
        .map(|s| json!({ "Subnet": s.subnet.to_string(), "Gateway": s.gateway.to_string() }))
        .collect();
    let containers: serde_json::Map<String, Value> = on
        .iter()
        .map(|e| {
            let v4 = e.ipv4.map(|a| format!("{a}/{}", prefix(network.ipv4.as_ref()))).unwrap_or_default();
            let v6 = e.ipv6.map(|a| format!("{a}/{}", prefix(network.ipv6.as_ref()))).unwrap_or_default();
            let entry = json!({ "Name": e.container_name, "EndpointID": endpoint_id(e), "MacAddress": e.mac.to_string(), "IPv4Address": v4, "IPv6Address": v6 });
            (e.container.clone(), entry)
        })
        .collect();
    // The bridge name a Linux host's engine gave a network itself (`dz-` and its id) is not the user's option.
    let mut options = network.options.clone();
    if options
        .get(doze_runspec::net::OPT_BRIDGE_NAME)
        .is_some_and(|name| {
            *name
                == format!(
                    "{}{}",
                    crate::engine::HOST_BRIDGE_PREFIX,
                    network.id.chars().take(12).collect::<String>()
                )
        })
    {
        options.remove(doze_runspec::net::OPT_BRIDGE_NAME);
    }
    json!({
        "Name": network.name, "Id": network.id, "Created": rfc3339_ms(created_ms), "Scope": "local", "Driver": "bridge",
        "EnableIPv4": network.ipv4.is_some(), "EnableIPv6": network.enable_ipv6, "IPAM": { "Driver": "default", "Config": config },
        "Internal": network.internal, "Attachable": network.attachable, "Ingress": false, "ConfigFrom": { "Network": "" }, "ConfigOnly": false,
        "Containers": containers, "Options": options, "Labels": network.labels,
    })
}

/// An endpoint has no id of its own in the engine's state: Docker's clients want one, so it is made of what
/// names it.
pub(super) fn endpoint_id(endpoint: &Endpoint) -> String {
    doze_oci::Digest::of(format!("{} {}", endpoint.container, endpoint.network).as_bytes())
        .hex()
        .to_owned()
}

/// A network as the list and inspect calls need it: name, id, driver, labels, and its JSON.
type Listed = (String, String, String, BTreeMap<String, String>, Value);

fn all_networks<F: Fs>(x: &Exchange<'_, F>) -> Vec<Listed> {
    let mut all: Vec<_> = x
        .engine
        .network_list()
        .iter()
        .filter(|(n, _, _)| !crate::build::kit::is_managed(&n.labels))
        .map(|(n, created, on)| {
            (
                n.name.clone(),
                n.id.clone(),
                "bridge".to_owned(),
                n.labels.clone(),
                network_json(n, *created, on),
            )
        })
        .collect();
    let fixed = x
        .engine
        .networks()
        .into_iter()
        .filter(|n| n.name != "bridge");
    all.extend(fixed.map(|n| {
        (
            n.name.clone(),
            n.id.clone(),
            n.driver.clone(),
            BTreeMap::new(),
            fixed_json(&n),
        )
    }));
    all
}

fn network_create<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    let body: NetworkCreateRequest = x.parse()?;
    if !matches!(body.driver.as_str(), "" | "bridge") {
        return Err(not_yet(
            &format!("the network driver {}", body.driver),
            "only bridge networks are built",
        ));
    }
    let ipam = body.ipam.unwrap_or_default();
    let pick = |f: fn(&doze_dockerapi::body::IpamConfig) -> &String| {
        ipam.config
            .iter()
            .map(f)
            .filter(|s| !s.is_empty())
            .cloned()
            .collect::<Vec<_>>()
    };
    let request = NetworkRequest {
        name: body.name,
        subnets: pick(|c| &c.subnet),
        gateways: pick(|c| &c.gateway),
        ip_ranges: pick(|c| &c.ip_range),
        aux_addresses: ipam
            .config
            .iter()
            .flat_map(|c| c.auxiliary_addresses.clone())
            .collect(),
        internal: body.internal,
        attachable: body.attachable,
        labels: body.labels,
        options: body.options,
        ..NetworkRequest::default()
    };
    let network = x.engine.network_create(request).map_err(api_error)?;
    x.json(201, &json!({ "Id": network.id, "Warning": "" }))
}

fn volume_prune<F: Fs>(
    x: &mut Exchange<'_, F>,
    filters: &doze_dockerapi::Filters,
) -> Result<(), ApiError> {
    let all = filters
        .get("all")
        .first()
        .is_some_and(|a| a == "true" || a == "1");
    let mut rest = doze_dockerapi::Filters::default();
    for key in filters.keys().filter(|k| *k != "all") {
        for value in filters.get(key) {
            rest.add(key, value);
        }
    }
    let filter = super::imagefilter::PruneFilter::read(&rest, &["label", "label!"])?;
    let removed = x
        .engine
        .volume_prune(all, &|labels| filter.keeps(labels, 0))
        .map_err(api_error)?;
    x.json(
        200,
        &json!({ "VolumesDeleted": removed, "SpaceReclaimed": 0 }),
    )
}

fn network_prune<F: Fs>(
    x: &mut Exchange<'_, F>,
    filters: &doze_dockerapi::Filters,
) -> Result<(), ApiError> {
    // Moby takes `until` too; a network here keeps no time of making, so it is refused, not passed over.
    let filter = super::imagefilter::PruneFilter::read(filters, &["label", "label!"])?;
    let unused: Vec<String> = x
        .engine
        .network_list()
        .iter()
        .filter(|(n, _, on)| {
            on.is_empty()
                && !n.is_default_bridge()
                && !crate::build::kit::is_managed(&n.labels)
                && filter.keeps(&n.labels, 0)
        })
        .map(|(n, _, _)| n.name.clone())
        .collect();
    let stopped_users: Vec<String> = x
        .engine
        .list()
        .iter()
        .flat_map(|c| {
            let first = match &c.request.network_mode {
                doze_runspec::NetworkMode::Named(n) => Some(n.clone()),
                _ => None,
            };
            first.into_iter().chain(c.request.extra_networks.clone())
        })
        .collect();
    let mut deleted = Vec::new();
    for name in unused.into_iter().filter(|n| !stopped_users.contains(n)) {
        x.engine.network_remove(&name).map_err(api_error)?;
        deleted.push(name);
    }
    x.json(200, &json!({ "NetworksDeleted": deleted }))
}

fn networks<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    match route {
        Route::NetworkList(filters) => {
            let by_id = |id: &str| {
                filters.get("id").is_empty()
                    || filters.get("id").iter().any(|p| id.starts_with(p.as_str()))
            };
            let by_name = |name: &str| {
                filters.get("name").is_empty()
                    || filters
                        .get("name")
                        .iter()
                        .any(|p| name.contains(p.as_str()))
            };
            let listed: Vec<Value> = all_networks(x)
                .into_iter()
                .filter(|(name, id, driver, labels, _)| {
                    by_name(name)
                        && by_id(id)
                        && filters.exact_match("driver", driver)
                        && filters.match_kv_list("label", labels)
                })
                .map(|(.., json)| json)
                .collect();
            x.json(200, &listed)
        }
        Route::NetworkInspect { id, .. } => {
            let all = all_networks(x);
            let found = all
                .iter()
                .find(|(name, full, ..)| *name == id || *full == id)
                .or_else(|| {
                    all.iter()
                        .find(|(_, full, ..)| id.len() >= 4 && full.starts_with(&id))
                });
            let (.., json) =
                found.ok_or_else(|| ApiError::NotFound(format!("network {id} not found")))?;
            x.json(200, json)
        }
        Route::NetworkCreate => network_create(x),
        Route::NetworkRemove { id } => {
            let name = network_name(x, &id)?;
            engine.network_remove(&name).map_err(api_error)?;
            x.empty(204);
            Ok(())
        }
        Route::NetworkConnect { id } => {
            let body: NetworkConnectRequest = x.parse()?;
            let aliases = body.endpoint_config.map(|e| e.aliases).unwrap_or_default();
            engine
                .network_attach(&network_name(x, &id)?, &body.container, true, &aliases)
                .map_err(api_error)?;
            x.empty(200);
            Ok(())
        }
        Route::NetworkDisconnect { id } => {
            let body: NetworkDisconnectRequest = x.parse()?;
            engine
                .network_attach(&network_name(x, &id)?, &body.container, false, &[])
                .map_err(api_error)?;
            x.empty(200);
            Ok(())
        }
        Route::NetworkPrune(filters) => network_prune(x, &filters),
        _ => Err(not_yet("this call", "nothing in the engine is behind it")),
    }
}

/// The name of the network a client names by name, id or id prefix.
fn network_name<F: Fs>(x: &Exchange<'_, F>, wanted: &str) -> Result<String, ApiError> {
    let all = all_networks(x);
    let found = all
        .iter()
        .find(|(name, id, ..)| name == wanted || id == wanted)
        .or_else(|| {
            all.iter()
                .find(|(_, id, ..)| wanted.len() >= 4 && id.starts_with(wanted))
        });
    found
        .map(|(name, ..)| name.clone())
        .ok_or_else(|| ApiError::NotFound(format!("network {wanted} not found")))
}

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    match route {
        Route::VolumeList(filters) => {
            let dangling = |users: &Vec<String>| {
                filters
                    .get("dangling")
                    .first()
                    .is_none_or(|d| (d == "true" || d == "1") == users.is_empty())
            };
            let volumes: Vec<Value> = engine
                .volumes()
                .iter()
                .filter(|(v, users)| {
                    !crate::build::kit::is_managed(&v.labels)
                        && filters.fuzzy_match("name", &v.name)
                        && filters.match_kv_list("label", &v.labels)
                        && dangling(users)
                })
                .map(|(v, _)| volume_json(v, None))
                .collect();
            x.json(200, &json!({ "Volumes": volumes, "Warnings": [] }))
        }
        Route::VolumeCreate => {
            let body: VolumeCreateRequest = x.parse()?;
            if !body.driver.is_empty() && body.driver != "local" {
                return Err(ApiError::NotFound(format!(
                    "plugin \"{}\" not found",
                    body.driver
                )));
            }
            let name = Some(body.name).filter(|n| !n.is_empty());
            let record = engine
                .volume_create(name, body.labels, body.driver_opts)
                .map_err(api_error)?;
            x.json(201, &volume_json(&record, None))
        }
        Route::VolumeInspect { name } => {
            let found = engine.volumes().into_iter().find(|(v, _)| v.name == name);
            let (record, _) =
                found.ok_or_else(|| ApiError::NotFound(format!("get {name}: no such volume")))?;
            x.json(200, &volume_json(&record, None))
        }
        Route::VolumeRemove { name, .. } => {
            let managed = engine
                .volumes()
                .iter()
                .any(|(v, _)| v.name == name && crate::build::kit::is_managed(&v.labels));
            if managed {
                return Err(crate::build::kit::refusal(&format!("volume {name}")));
            }
            engine.volume_remove(&name).map_err(api_error)?;
            x.empty(204);
            Ok(())
        }
        Route::VolumePrune(filters) => volume_prune(x, &filters),
        other => networks(x, other),
    }
}
