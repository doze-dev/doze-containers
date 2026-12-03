//! Containers and images as Docker's JSON shows them.

use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_oci::{ImageConfig, Reference};
use doze_runspec::{Host, Mount, NetworkMode, resolve};
use serde_json::{Value, json};

use super::create::labels;
use crate::engine::Engine;
use crate::state::{ContainerRecord, ImageRecord, Phase};
use crate::util::{now_ms, rfc3339_ms};

/// Docker's `units.HumanDuration`.
pub(crate) fn human(ms: u64) -> String {
    let secs = ms / 1000;
    let (minutes, hours) = (secs / 60, (secs as f64 / 3600.0).round() as u64);
    match secs {
        0 => "Less than a second".to_owned(),
        1 => "1 second".to_owned(),
        2..=59 => format!("{secs} seconds"),
        60..=119 => "About a minute".to_owned(),
        _ if minutes < 60 => format!("{minutes} minutes"),
        _ if hours == 1 => "About an hour".to_owned(),
        _ if hours < 48 => format!("{hours} hours"),
        _ if hours < 24 * 7 * 2 => format!("{} days", hours / 24),
        _ if hours < 24 * 30 * 2 => format!("{} weeks", hours / 24 / 7),
        _ if hours < 24 * 365 * 2 => format!("{} months", hours / 24 / 30),
        _ => format!("{} years", hours / 24 / 365),
    }
}

/// `running`, `exited`, ... as Docker names a container's state. A sleeping one is `running` (decision D11).
pub(crate) fn state_word(record: &ContainerRecord) -> &'static str {
    match (record.phase, record.asleep) {
        (_, true) | (Phase::Running, _) => "running",
        (Phase::Created, _) => "created",
        (Phase::Paused, _) => "paused",
        (Phase::Exited, _) => "exited",
    }
}

/// The `STATUS` column of `docker ps`.
pub(crate) fn status_line<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> String {
    let now = now_ms();
    let up = || {
        let since = human(now.saturating_sub(record.started_ms.unwrap_or(now)));
        let health = engine
            .health_of(&record.id)
            .map(|h| match h.status().as_str() {
                "starting" => " (health: starting)".to_owned(),
                other => format!(" ({other})"),
            });
        format!("Up {since}{}", health.unwrap_or_default())
    };
    match state_word(record) {
        "created" => "Created".to_owned(),
        "paused" => format!("{} (Paused)", up()),
        "running" => up(),
        _ => format!(
            "Exited ({}) {} ago",
            record.exit_code.unwrap_or(0),
            human(now.saturating_sub(record.finished_ms.unwrap_or(now)))
        ),
    }
}

fn image_of<F: Fs>(
    engine: &Engine<F>,
    record: &ContainerRecord,
) -> Option<(ImageRecord, Arc<ImageConfig>)> {
    let image = engine
        .images()
        .into_iter()
        .find(|i| i.digest == record.image_digest)?;
    let config = engine.config_of(&image).ok()?;
    Some((image, config))
}

fn mounts(record: &ContainerRecord) -> Vec<Value> {
    record
        .request
        .mounts
        .iter()
        .filter_map(|mount| match mount {
            Mount::Bind { source, target, read_only, propagation } => Some(json!({
                "Type": "bind", "Source": source, "Destination": target, "Mode": "", "RW": !read_only,
                "Propagation": propagation.map_or("rprivate", doze_runspec::Propagation::as_str),
            })),
            Mount::Volume { name, target, read_only, .. } => {
                let name = name.clone().unwrap_or_default();
                Some(json!({
                    "Type": "volume", "Name": name, "Source": format!("/var/lib/docker/volumes/{name}/_data"),
                    "Destination": target, "Driver": "local", "Mode": if *read_only { "ro" } else { "z" }, "RW": !read_only, "Propagation": "",
                }))
            }
            Mount::Tmpfs { .. } => None,
        })
        .collect()
}

fn network_name(record: &ContainerRecord) -> String {
    match &record.request.network_mode {
        NetworkMode::Bridge => "bridge".to_owned(),
        NetworkMode::Host => "host".to_owned(),
        NetworkMode::None => "none".to_owned(),
        NetworkMode::Container(id) => format!("container:{id}"),
        NetworkMode::Named(name) => name.clone(),
    }
}

fn networks<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> Value {
    let (endpoints, _) = engine.net_of(&record.id);
    let all = engine.network_list();
    if endpoints.is_empty() {
        // Not running, or in the host's, another container's or no network: the name it was asked for, no address.
        let name = network_name(record);
        let id = all
            .iter()
            .find(|(n, ..)| n.name == name)
            .map(|(n, ..)| n.id.clone())
            .unwrap_or_default();
        return json!({ name: { "IPAMConfig": null, "Links": null, "Aliases": null, "MacAddress": "", "DriverOpts": null, "GwPriority": 0,
            "NetworkID": id, "EndpointID": "", "Gateway": "", "IPAddress": "", "IPPrefixLen": 0, "IPv6Gateway": "",
            "GlobalIPv6Address": "", "GlobalIPv6PrefixLen": 0, "DNSNames": null } });
    }
    let mut out = serde_json::Map::new();
    for endpoint in &endpoints {
        let network = all
            .iter()
            .find(|(n, ..)| n.name == endpoint.network)
            .map(|(n, ..)| n);
        let v4 = network.and_then(|n| n.ipv4.as_ref());
        let user_defined = network.is_some_and(|n| !n.is_default_bridge());
        let mut names = vec![record.name.clone()];
        names.extend(endpoint.aliases.iter().cloned());
        names.push(record.id.chars().take(12).collect());
        out.insert(endpoint.network.clone(), json!({
            "IPAMConfig": null, "Links": null, "Aliases": if endpoint.aliases.is_empty() { Value::Null } else { json!(endpoint.aliases) },
            "MacAddress": endpoint.mac.to_string(), "DriverOpts": null, "GwPriority": endpoint.gw_priority,
            "NetworkID": network.map(|n| n.id.clone()).unwrap_or_default(), "EndpointID": super::misc::endpoint_id(endpoint),
            "Gateway": v4.map(|s| s.gateway.to_string()).unwrap_or_default(), "IPAddress": endpoint.ipv4.map(|a| a.to_string()).unwrap_or_default(),
            "IPPrefixLen": v4.map_or(0, |s| s.subnet.prefix()), "IPv6Gateway": "", "GlobalIPv6Address": endpoint.ipv6.map(|a| a.to_string()).unwrap_or_default(),
            "GlobalIPv6PrefixLen": 0, "DNSNames": if user_defined { json!(names) } else { Value::Null },
        }));
    }
    Value::Object(out)
}

/// `NetworkSettings.Ports`: where on the Mac each port is published.
fn ports_json<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> Value {
    let (_, published) = engine.net_of(&record.id);
    let mut out = serde_json::Map::new();
    for binding in &published {
        let key = format!("{}/{}", binding.container_port, binding.protocol.as_str());
        let entry = json!({ "HostIp": binding.host_ip.to_string(), "HostPort": binding.host_port.to_string() });
        if let Value::Array(list) = out.entry(key).or_insert_with(|| json!([])) {
            list.push(entry);
        }
    }
    Value::Object(out)
}

/// `Ports` of a `docker ps` row.
fn port_rows<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> Vec<Value> {
    let (_, published) = engine.net_of(&record.id);
    published
        .iter()
        .map(|p| json!({ "IP": p.host_ip.to_string(), "PrivatePort": p.container_port, "PublicPort": p.host_port, "Type": p.protocol.as_str() }))
        .collect()
}

/// `GET /containers/json`'s entry for one container.
pub(crate) fn summary<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> Value {
    let found = image_of(engine, record);
    let command = found
        .as_ref()
        .and_then(|(_, config)| {
            resolve(
                config,
                &record.request,
                &Host {
                    container_id: record.id.clone(),
                    ..Host::default()
                },
            )
            .ok()
        })
        .map(|p| p.argv.join(" "))
        .unwrap_or_default();
    let image_id = found
        .as_ref()
        .map(|(i, _)| i.config.to_string())
        .unwrap_or_default();
    json!({
        "Id": record.id, "Names": [format!("/{}", record.name)], "Image": record.image, "ImageID": image_id,
        "Command": command, "Created": record.created_ms / 1000, "Ports": port_rows(engine, record), "Labels": labels(record),
        "State": state_word(record), "Status": status_line(engine, record),
        "HostConfig": { "NetworkMode": network_name(record) },
        "NetworkSettings": { "Networks": networks(engine, record) }, "Mounts": mounts(record),
    })
}

fn state<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> Value {
    let word = state_word(record);
    let running = matches!(word, "running" | "paused");
    let mut state = json!({
        "Status": word, "Running": running, "Paused": word == "paused", "Restarting": false, "OOMKilled": record.oom, "Dead": false,
        "Pid": if running { engine.pid_of(&record.id) } else { 0 }, "ExitCode": if running { 0 } else { record.exit_code.unwrap_or(0) },
        "Error": record.error, "StartedAt": rfc3339_ms(record.started_ms.unwrap_or(0)), "FinishedAt": rfc3339_ms(record.finished_ms.unwrap_or(0)),
    });
    if let (Some(health), Some(object)) = (engine.health_of(&record.id), state.as_object_mut()) {
        // The health machine's times are on the daemon's own clock; Docker shows them on the wall's.
        let (wall, mono) = (crate::util::now_nanos(), Engine::<F>::mono());
        let at = |then: std::time::Duration| {
            crate::util::rfc3339_nanos(wall.saturating_sub(mono.saturating_sub(then).as_nanos()))
        };
        let entry = |p: &doze_runspec::ProbeResult| json!({ "Start": at(p.start), "End": at(p.end), "ExitCode": p.exit_code, "Output": p.output });
        let log: Vec<Value> = health.log().iter().map(entry).collect();
        object.insert("Health".into(), json!({ "Status": health.status().as_str(), "FailingStreak": health.failing_streak(), "Log": log }));
    }
    state
}

/// `GET /containers/{id}/json`.
pub(crate) fn container<F: Fs>(engine: &Engine<F>, record: &ContainerRecord) -> Value {
    let found = image_of(engine, record);
    let host = Host {
        container_id: record.id.clone(),
        ..Host::default()
    };
    let process = found
        .as_ref()
        .and_then(|(_, config)| resolve(config, &record.request, &host).ok());
    let raw = record.docker.clone().unwrap_or_else(|| json!({}));
    let mut host_config = raw
        .get("HostConfig")
        .cloned()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(object) = host_config.as_object_mut() {
        host_defaults(object, record);
    }
    let config = config_json(
        record,
        raw,
        process.as_ref(),
        found.as_ref().map(|(_, c)| c.as_ref()),
    );
    let argv = process.as_ref().map(|p| p.argv.clone()).unwrap_or_default();
    json!({
        "Id": record.id, "Created": rfc3339_ms(record.created_ms), "Path": argv.first().cloned().unwrap_or_default(),
        "Args": argv.get(1..).unwrap_or_default(), "State": state(engine, record),
        "Image": found.as_ref().map(|(i, _)| i.config.to_string()).unwrap_or_default(),
        "ResolvConfPath": "", "HostnamePath": "", "HostsPath": "", "LogPath": "", "Name": format!("/{}", record.name),
        "RestartCount": record.restart_count, "Driver": "erofs", "Platform": "linux", "MountLabel": "", "ProcessLabel": "",
        "AppArmorProfile": "", "ExecIDs": null, "HostConfig": host_config,
        "GraphDriver": { "Data": null, "Name": "erofs" }, "Mounts": mounts(record), "Config": config,
        "NetworkSettings": { "SandboxID": "", "SandboxKey": "", "Ports": ports_json(engine, record), "Networks": networks(engine, record) },
    })
}

/// What Docker's daemon fills in of a `HostConfig` the client left at its zero values.
fn host_defaults(object: &mut serde_json::Map<String, Value>, record: &ContainerRecord) {
    let is = |object: &serde_json::Map<String, Value>, key: &str, value: Value| {
        object.get(key).is_none_or(|v| *v == value || v.is_null())
    };
    if is(object, "NetworkMode", json!("default")) || is(object, "NetworkMode", json!("")) {
        object.insert("NetworkMode".into(), json!(network_name(record)));
    }
    if is(object, "IpcMode", json!("")) {
        object.insert("IpcMode".into(), json!("private"));
    }
    if is(object, "ShmSize", json!(0)) {
        object.insert("ShmSize".into(), json!(64 << 20));
    }
    if is(object, "MemorySwappiness", json!(-1)) {
        object.insert("MemorySwappiness".into(), Value::Null);
    }
    let memory = object.get("Memory").and_then(Value::as_i64).unwrap_or(0);
    if memory > 0 && is(object, "MemorySwap", json!(0)) {
        object.insert("MemorySwap".into(), json!(memory.saturating_mul(2)));
    }
    if !record.request.privileged {
        let paths: [(&str, &[&str]); 2] = [
            ("MaskedPaths", &doze_runspec::MASKED_PATHS),
            ("ReadonlyPaths", &doze_runspec::READ_ONLY_PATHS),
        ];
        for (key, paths) in paths {
            if object.get(key).is_none_or(Value::is_null) {
                object.insert(key.to_owned(), json!(paths));
            }
        }
    }
}

/// `Config.Env` as Docker stores it: what the client set, then what the image sets and the client did not.
fn stored_env(record: &ContainerRecord, image: Option<&ImageConfig>) -> Vec<String> {
    let key = |entry: &str| entry.split('=').next().unwrap_or_default().to_owned();
    let mut env: Vec<String> = record
        .request
        .env
        .iter()
        .filter(|e| e.contains('='))
        .cloned()
        .collect();
    let set: Vec<String> = env.iter().map(|e| key(e)).collect();
    let inherited = image
        .into_iter()
        .flat_map(|c| c.config.env.iter())
        .filter(|e| !set.contains(&key(e)));
    env.extend(inherited.cloned());
    env
}

/// `Config` of an inspect: what the client sent at create, with what the image and the merge decided over it.
fn config_json(
    record: &ContainerRecord,
    raw: Value,
    process: Option<&doze_runspec::ProcessSpec>,
    image: Option<&ImageConfig>,
) -> Value {
    let mut config = raw;
    let Some(object) = config.as_object_mut() else {
        return json!({});
    };
    object.remove("HostConfig");
    object.remove("NetworkingConfig");
    if let Some(process) = process {
        let unset = image.is_some_and(|c| c.config.working_dir.is_empty())
            && record.request.working_dir.is_none();
        object.insert("Hostname".into(), json!(process.hostname));
        object.insert("Env".into(), json!(stored_env(record, image)));
        object.insert(
            "WorkingDir".into(),
            json!(if unset {
                ""
            } else {
                process.working_dir.as_str()
            }),
        );
        object.insert("Labels".into(), json!(labels_over(record, &process.labels)));
        object.insert("Image".into(), json!(record.image));
        object.insert("Tty".into(), json!(process.tty));
        object.insert("OpenStdin".into(), json!(process.open_stdin));
    }
    if let Some(image) = image {
        for (key, value) in [
            ("Cmd", json!(image.config.cmd)),
            ("Entrypoint", json!(image.config.entrypoint)),
            ("User", json!(image.config.user)),
        ] {
            if object.get(key).is_none_or(Value::is_null) {
                object.insert(key.to_owned(), value);
            }
        }
    }
    config
}

/// The merged labels, with the one a sleeping container shows (decision D11).
fn labels_over(
    record: &ContainerRecord,
    merged: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut all = merged.clone();
    all.extend(labels(record));
    all
}

/// The image a classic build made this one from, as Moby shows it; empty for any other image.
fn parent_of(image: &ImageRecord) -> String {
    image
        .parent
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// An image's names as Docker lists them: tags (`alpine:3.20`) and digests (`alpine@sha256:...`).
pub(crate) fn names(image: &ImageRecord) -> (Vec<String>, Vec<String>) {
    let mut tags = Vec::new();
    let mut digests = Vec::new();
    for name in &image.references {
        // An intermediate image of a classic build has no name a client sees (Moby's `<none>`).
        if crate::build::classic::is_intermediate(name) {
            continue;
        }
        let Ok(reference) = name.parse::<Reference>() else {
            continue;
        };
        let familiar = reference.familiar();
        let repository = familiar.split('@').next().unwrap_or_default();
        let repository = match repository.rsplit_once(':') {
            Some((head, tail)) if !tail.contains('/') => head,
            _ => repository,
        };
        if let Some(tag) = reference.tag() {
            tags.push(format!("{repository}:{tag}"));
        } else if reference.digest().is_none() {
            tags.push(format!("{repository}:latest"));
        }
        let pinned = format!("{repository}@{}", image.top);
        if !digests.contains(&pinned) {
            digests.push(pinned);
        }
    }
    (tags, digests)
}

fn size(image: &ImageRecord) -> u64 {
    image.layers.iter().map(|l| l.image_bytes).sum()
}

/// `GET /images/json`'s entry for one image.
pub(crate) fn image_summary<F: Fs>(engine: &Engine<F>, image: &ImageRecord) -> Value {
    let (tags, digests) = names(image);
    let config = engine.config_of(image).ok();
    let containers = engine
        .list()
        .iter()
        .filter(|c| c.image_digest == image.digest)
        .count();
    json!({
        "Id": image.config.to_string(), "ParentId": parent_of(image), "RepoTags": tags, "RepoDigests": digests,
        "Created": image.pulled_ms / 1000, "Size": size(image), "SharedSize": -1,
        "Labels": config.map(|c| c.config.labels.clone()), "Containers": containers,
    })
}

/// `GET /images/{name}/json`.
pub(crate) fn image<F: Fs>(engine: &Engine<F>, image: &ImageRecord) -> Value {
    let (tags, digests) = names(image);
    let config = engine.config_of(image).ok();
    let (created, architecture, os, runtime, layers) =
        config.as_ref().map_or_else(Default::default, |c| {
            (
                c.created.clone().unwrap_or_default(),
                c.architecture.clone(),
                c.os.clone(),
                json!(c.config),
                json!(c.rootfs.diff_ids),
            )
        });
    // What `docker commit -a -m` wrote: the config's author, and the comment of its last history entry.
    let raw: Value = engine
        .blob(&image.config)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let author = raw
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let comment = raw
        .get("history")
        .and_then(Value::as_array)
        .and_then(|h| h.last())
        .and_then(|h| h.get("comment"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    json!({
        "Id": image.config.to_string(), "RepoTags": tags, "RepoDigests": digests, "Parent": parent_of(image), "Comment": comment,
        "Created": created, "DockerVersion": "", "Author": author, "Architecture": architecture, "Os": os, "Size": size(image),
        "GraphDriver": { "Data": null, "Name": "erofs" }, "RootFS": { "Type": "layers", "Layers": layers },
        "Metadata": { "LastTagTime": rfc3339_ms(image.pulled_ms) }, "Config": runtime,
    })
}
