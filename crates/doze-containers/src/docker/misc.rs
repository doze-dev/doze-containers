//! Volumes, and networks in name.

use doze_dockerapi::body::VolumeCreateRequest;
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::{Value, json};

use super::{Exchange, api_error, not_yet};
use crate::state::{NetworkRecord, VolumeRecord};
use crate::util::rfc3339_ms;

pub(super) fn volume_json(volume: &VolumeRecord, users: Option<usize>) -> Value {
    let mut out = json!({
        "CreatedAt": rfc3339_ms(volume.created_ms), "Driver": "local", "Labels": volume.labels,
        "Mountpoint": format!("/var/lib/docker/volumes/{}/_data", volume.name), "Name": volume.name,
        "Options": volume.options, "Scope": "local",
    });
    if let (Some(users), Some(object)) = (users, out.as_object_mut()) {
        object.insert("UsageData".into(), json!({ "Size": -1, "RefCount": users }));
    }
    out
}

fn network_json(network: &NetworkRecord) -> Value {
    json!({
        "Name": network.name, "Id": network.id, "Created": rfc3339_ms(network.created_ms), "Scope": "local", "Driver": network.driver,
        "EnableIPv4": network.driver == "bridge", "EnableIPv6": false, "IPAM": { "Driver": "default", "Options": null, "Config": [] },
        "Internal": false, "Attachable": false, "Ingress": false, "ConfigFrom": { "Network": "" }, "ConfigOnly": false,
        "Containers": {}, "Options": {}, "Labels": {},
    })
}

const NETWORKS_WAIT: &str = "the guest's networking is being built and is not wired to the engine; the default networks exist in name and containers have loopback only";

fn networks<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    match route {
        Route::NetworkList(filters) => {
            let by_id = |n: &NetworkRecord| {
                filters.get("id").is_empty()
                    || filters
                        .get("id")
                        .iter()
                        .any(|p| n.id.starts_with(p.as_str()))
            };
            let wanted = |n: &&NetworkRecord| {
                filters.fuzzy_match("name", &n.name)
                    && filters.exact_match("driver", &n.driver)
                    && by_id(n)
            };
            let networks: Vec<Value> = engine
                .networks()
                .iter()
                .filter(wanted)
                .map(network_json)
                .collect();
            x.json(200, &networks)
        }
        Route::NetworkInspect { id, .. } => {
            let networks = engine.networks();
            let found = networks
                .iter()
                .find(|n| n.name == id || n.id == id || (id.len() >= 4 && n.id.starts_with(&id)));
            let network =
                found.ok_or_else(|| ApiError::NotFound(format!("network {id} not found")))?;
            x.json(200, &network_json(network))
        }
        Route::NetworkPrune(_) => x.json(200, &json!({ "NetworksDeleted": [] })),
        _ => Err(not_yet("user-defined networks", NETWORKS_WAIT)),
    }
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
                    filters.fuzzy_match("name", &v.name)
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
            engine.volume_remove(&name).map_err(api_error)?;
            x.empty(204);
            Ok(())
        }
        Route::VolumePrune(filters) => {
            let all = filters
                .get("all")
                .first()
                .is_some_and(|a| a == "true" || a == "1");
            let removed = engine.volume_prune(all).map_err(api_error)?;
            x.json(
                200,
                &json!({ "VolumesDeleted": removed, "SpaceReclaimed": 0 }),
            )
        }
        other => networks(x, other),
    }
}
