//! Volumes: list, create, inspect, remove and prune, and a volume as Docker's clients read it.

use doze_dockerapi::body::VolumeCreateRequest;
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::{Value, json};

use super::{Exchange, api_error, not_yet};
use crate::state::VolumeRecord;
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
        _ => Err(not_yet("this call", "nothing in the engine is behind it")),
    }
}
