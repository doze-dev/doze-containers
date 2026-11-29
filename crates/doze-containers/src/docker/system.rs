//! `_ping`, `version`, `info`, `system/df`, `events`.

use std::io::Write;
use std::time::Duration;

use doze_dockerapi::events::{EventFilter, EventMessage};
use doze_dockerapi::parse::{Timestamp, parse_timestamp};
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::json;

use super::http::peer_gone;
use super::{Exchange, VERSIONS, inspect, not_yet};
use crate::state::Happening;
use crate::util::{now_nanos, rfc3339_nanos};

const SERVER_VERSION: &str = concat!("29.0.0-doze.", env!("CARGO_PKG_VERSION"));
/// What is true of this engine and a Docker client should be told once, in `info`.
const NETWORK_NOTE: &str = "Doze Containers: published ports are TCP over IPv4 on the Mac; UDP and IPv6 bindings are recorded and reachable at the VM's address only.";

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    match route {
        Route::Ping { .. } => {
            let extra = vec![
                ("Builder-Version", "1".to_owned()),
                (
                    "Cache-Control",
                    "no-cache, no-store, must-revalidate".to_owned(),
                ),
                ("Pragma", "no-cache".to_owned()),
                ("Swarm", "inactive".to_owned()),
                ("Content-Type", "text/plain; charset=utf-8".to_owned()),
            ];
            x.headers(200, extra, b"OK");
            Ok(())
        }
        Route::Version => version(x),
        Route::Info => info(x),
        Route::SystemDf(_) => df(x),
        Route::Events(params) => {
            let now = Timestamp::from_nanos(i64::try_from(now_nanos()).unwrap_or(i64::MAX));
            let since = params
                .since
                .as_deref()
                .map(|s| parse_timestamp(s, now))
                .transpose()?;
            let until = params
                .until
                .as_deref()
                .map(|s| parse_timestamp(s, now))
                .transpose()?;
            events(
                x,
                &EventFilter::new(params.filters, since, until)?,
                since.is_some(),
            );
            Ok(())
        }
        _ => Err(not_yet(
            "registry logins",
            "pulls are anonymous, and a login that checked nothing would be a lie",
        )),
    }
}

fn version<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    let (api, min) = (VERSIONS.max.to_string(), VERSIONS.min.to_string());
    let kernel = "6.18.58";
    x.json(200, &json!({
        "Platform": { "Name": "Doze Containers" },
        "Components": [{ "Name": "Engine", "Version": SERVER_VERSION, "Details": {
            "ApiVersion": api, "MinAPIVersion": min, "Arch": "arm64", "Os": "linux", "KernelVersion": kernel,
            "GitCommit": "", "GoVersion": "none (Rust)", "BuildTime": "", "Experimental": "false" } }],
        "Version": SERVER_VERSION, "ApiVersion": api, "MinAPIVersion": min, "GitCommit": "", "GoVersion": "none (Rust)",
        "Os": "linux", "Arch": "arm64", "KernelVersion": kernel, "BuildTime": "",
    }))
}

fn info<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    let containers = x.engine.list();
    let count = |word: &str| {
        containers
            .iter()
            .filter(|c| inspect::state_word(c) == word)
            .count()
    };
    let config = &x.engine.config;
    let name = std::env::var("HOSTNAME").unwrap_or_else(|_| "doze".to_owned());
    x.json(200, &json!({
        "ID": "doze-containers", "Containers": containers.len(), "ContainersRunning": count("running"),
        "ContainersPaused": count("paused"), "ContainersStopped": count("exited") + count("created"),
        "Images": x.engine.images().len(), "Driver": "erofs", "DriverStatus": [["Layers", "EROFS, one image per layer, stacked with overlayfs"]],
        "Plugins": { "Volume": ["local"], "Network": ["bridge", "host", "null"], "Authorization": null, "Log": ["doze"] },
        "MemoryLimit": true, "SwapLimit": false, "CpuCfsPeriod": true, "CpuCfsQuota": true, "CPUShares": true, "CPUSet": true,
        "PidsLimit": true, "IPv4Forwarding": true, "Debug": false, "NFd": 0, "OomKillDisable": false, "NGoroutines": 0,
        "SystemTime": rfc3339_nanos(now_nanos()), "LoggingDriver": "doze", "CgroupDriver": "cgroupfs", "CgroupVersion": "2",
        "NEventsListener": 0, "KernelVersion": "6.18.58", "OperatingSystem": "Doze Containers", "OSVersion": "", "OSType": "linux",
        "Architecture": "aarch64", "IndexServerAddress": "https://index.docker.io/v1/",
        "RegistryConfig": { "IndexConfigs": {}, "InsecureRegistryCIDRs": ["127.0.0.0/8"], "Mirrors": null },
        "NCPU": config.cpus, "MemTotal": u64::from(config.memory_mb) << 20, "GenericResources": null,
        "DockerRootDir": config.data.display().to_string(), "HttpProxy": "", "HttpsProxy": "", "NoProxy": "", "Name": name,
        "Labels": [], "ExperimentalBuild": false, "ServerVersion": SERVER_VERSION,
        "Runtimes": { "doze": { "path": "doze-guest" } }, "DefaultRuntime": "doze",
        "Swarm": { "NodeID": "", "NodeAddr": "", "LocalNodeState": "inactive", "ControlAvailable": false, "Error": "", "RemoteManagers": null },
        "LiveRestoreEnabled": true, "Isolation": "", "InitBinary": "docker-init",
        "ContainerdCommit": { "ID": "" }, "RuncCommit": { "ID": "" }, "InitCommit": { "ID": "" },
        "SecurityOptions": ["name=seccomp,profile=builtin", "name=cgroupns"], "Warnings": [NETWORK_NOTE],
    }))
}

fn df<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    // Volumes are measured by the agent when the VM is awake (a bounded walk); asleep, the last sizes are kept.
    x.engine.refresh_disk();
    let disk = x.engine.disk();
    let records = x.engine.list();
    let images: Vec<_> = x
        .engine
        .images()
        .iter()
        .map(|i| inspect::image_summary(x.engine, i))
        .collect();
    let containers: Vec<_> = records
        .iter()
        .map(|c| inspect::summary(x.engine, c))
        .collect();
    let sizes = x.engine.volume_sizes();
    let all_volumes = x.engine.volumes();
    let volumes: Vec<_> = all_volumes
        .iter()
        .map(|(v, users)| {
            super::misc::volume_json(v, Some((users.len(), sizes.get(&v.name).copied())))
        })
        .collect();
    let up = records
        .iter()
        .filter(|c| matches!(inspect::state_word(c), "running" | "paused"))
        .count();
    let used: Vec<_> = records.iter().map(|c| &c.image_digest).collect();
    let active_images = x
        .engine
        .images()
        .iter()
        .filter(|i| used.contains(&&i.digest))
        .count();
    let active_volumes = all_volumes
        .iter()
        .filter(|(_, users)| !users.is_empty())
        .count();
    let idle_volumes: u64 = all_volumes
        .iter()
        .filter(|(_, users)| users.is_empty())
        .filter_map(|(v, _)| sizes.get(&v.name))
        .sum();
    let usage = |active: usize, items: &[serde_json::Value], total: u64, reclaimable: u64| json!({ "ActiveCount": active, "TotalCount": items.len(), "TotalSize": total, "Reclaimable": reclaimable, "Items": items });
    x.json(200, &json!({
        "LayersSize": disk.images_bytes, "Images": images, "Containers": containers, "Volumes": volumes, "BuildCache": [],
        "ImageUsage": usage(active_images, &images, disk.images_bytes, disk.reclaimable_bytes),
        "ContainerUsage": usage(up, &containers, disk.containers_bytes, 0),
        "VolumeUsage": usage(active_volumes, &volumes, disk.volumes_bytes, idle_volumes),
        "BuildCacheUsage": usage(0, &[], 0, 0),
    }))
}

/// A logged happening as Docker's event, when Docker has one for it.
fn message(happening: &Happening) -> Option<EventMessage> {
    let docker = happening.docker.as_ref()?;
    let at = Timestamp::from_nanos(i64::try_from(happening.at_nanos).unwrap_or(i64::MAX));
    let mut event = EventMessage::new(&docker.kind, &docker.action, &docker.id, at);
    for (name, value) in &docker.attributes {
        event = event.with(name, value);
    }
    Some(event)
}

fn events<F: Fs>(x: &mut Exchange<'_, F>, filter: &EventFilter, replay: bool) {
    let (past, live) = x.engine.subscribe(replay.then_some(0));
    x.stream("application/json", |out, probe| {
        for event in past
            .iter()
            .filter_map(message)
            .filter(|e| filter.matches(e))
        {
            out.write_all(&event.to_line())?;
        }
        out.flush()?;
        loop {
            let now = Timestamp::from_nanos(i64::try_from(now_nanos()).unwrap_or(i64::MAX));
            if filter.ended(now) {
                return Ok(());
            }
            match live.recv_timeout(Duration::from_millis(250)) {
                Ok(happening) => {
                    if let Some(event) = message(&happening).filter(|e| filter.matches(e)) {
                        out.write_all(&event.to_line())?;
                        out.flush()?;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if peer_gone(probe) {
                        return Err(std::io::ErrorKind::BrokenPipe.into());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    });
}
