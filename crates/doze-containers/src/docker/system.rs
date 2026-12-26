//! `_ping`, `version`, `info`, `system/df`, `events`.

use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;

use doze_dockerapi::events::{EventFilter, EventMessage};
use doze_dockerapi::parse::{Timestamp, parse_timestamp};
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::json;

use super::{Exchange, VERSIONS, inspect, not_yet};
use crate::state::Happening;
use crate::util::{now_nanos, rfc3339_nanos};

const SERVER_VERSION: &str = concat!("29.0.0-doze.", env!("CARGO_PKG_VERSION"));
/// What is true of this engine and a Docker client should be told once, in `info`.
const NETWORK_NOTE: &str = "Doze Containers: published ports (TCP and UDP, IPv4 and IPv6) are bound on the Mac; a port under 1024 on every address only. UDP from a container reaches the Mac's bridge address, not its loopback or a .doze name.";

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    match route {
        Route::Ping { .. } => {
            let extra = vec![
                // BuildKit: `/grpc` and `/session` are served (`build/kit`). The CLI uses BuildKit whatever this
                // says when buildx is installed; without buildx it reads `2` and asks for it.
                ("Builder-Version", "2".to_owned()),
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
        Route::Auth => super::login::auth(x),
        // a daemon with no plugins
        Route::PluginList(_) => x.json(200, &json!([])),
        // Docker's words without an id, and its answer for an id it is not building: no build here has one (a
        // BuildKit build is cancelled through `/grpc`, the classic builder's by closing its connection)
        Route::BuildCancel { id } if id.is_empty() => {
            Err(ApiError::bad_request("build ID not provided"))
        }
        Route::BuildCancel { .. } => {
            x.send(200, Some("application/json"), b"");
            Ok(())
        }
        _ => Err(not_yet("this call", "nothing in the engine is behind it")),
    }
}

/// The kernel containers run on: the VM's (ours), or on a Linux host the host's own.
fn kernel(hosted: bool) -> String {
    if hosted {
        crate::host::kernel_release()
    } else {
        "6.18.58".to_owned()
    }
}

/// The architecture in Docker's words (`arm64`, `amd64`) and the kernel's (`aarch64`, `x86_64`).
fn arch() -> (&'static str, &'static str) {
    match std::env::consts::ARCH {
        "x86_64" => ("amd64", "x86_64"),
        _ => ("arm64", "aarch64"),
    }
}

/// CPUs and memory the containers have: the VM's, or on a Linux host the host's.
pub(super) fn machine<F: Fs>(engine: &crate::engine::Engine<F>) -> (u64, u64) {
    if !engine.config.hosted {
        let size = engine.vm_size();
        return (u64::from(size.cpus), u64::from(size.memory_mb) << 20);
    }
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    let memory = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| {
            m.lines()
                .find_map(|l| l.strip_prefix("MemTotal:"))
                .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        })
        .unwrap_or(0)
        * 1024;
    (cpus, memory)
}

/// The product's name in `/version`. Clients that tell engines apart look for the word "docker" or "podman" in it (Floci's
/// `ContainerEngineDetector` does, and treats an engine with neither as unknown). It says whose engine this is, and
/// what it is compatible with.
const PLATFORM: &str = "Doze Containers (Docker-compatible)";

fn version<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    let (api, min) = (VERSIONS.max.to_string(), VERSIONS.min.to_string());
    let kernel = kernel(x.engine.config.hosted);
    let (docker_arch, _) = arch();
    x.json(200, &json!({
        "Platform": { "Name": PLATFORM },
        "Components": [{ "Name": "Engine", "Version": SERVER_VERSION, "Details": {
            "ApiVersion": api, "MinAPIVersion": min, "Arch": docker_arch, "Os": "linux", "KernelVersion": kernel,
            "GitCommit": "", "GoVersion": "none (Rust)", "BuildTime": "", "Experimental": "false" } }],
        "Version": SERVER_VERSION, "ApiVersion": api, "MinAPIVersion": min, "GitCommit": "", "GoVersion": "none (Rust)",
        "Os": "linux", "Arch": docker_arch, "KernelVersion": kernel, "BuildTime": "",
    }))
}

/// Docker's `RegistryConfig`: the mirrors of Docker Hub and the registries reached without a certificate that
/// checks out (each as an index that is not secure), beside this machine's own, which every engine reaches so.
fn registry_config(kept: &crate::settings::Settings) -> serde_json::Value {
    let mirrors: Vec<String> = kept.mirrors.iter().map(|m| format!("{m}/")).collect();
    let mut indexes = serde_json::Map::new();
    indexes.insert(
        "docker.io".to_owned(),
        json!({ "Name": "docker.io", "Mirrors": mirrors, "Secure": true, "Official": true }),
    );
    for host in &kept.insecure {
        indexes.insert(
            host.clone(),
            json!({ "Name": host, "Mirrors": [], "Secure": false, "Official": false }),
        );
    }
    json!({ "IndexConfigs": indexes, "InsecureRegistryCIDRs": ["127.0.0.0/8"],
        "Mirrors": if mirrors.is_empty() { serde_json::Value::Null } else { json!(mirrors) } })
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
    let (cpus, memory) = machine(x.engine);
    // The settings a person keeps (`engine.configure`), as Docker's `info` says a daemon's: a proxy's password is
    // never part of it.
    let (kept, proxy) = (x.engine.kept(), x.engine.outbound.in_force());
    let shown =
        |a: Option<&crate::proxy::Address>| a.map(crate::proxy::Address::shown).unwrap_or_default();
    let kernel_arch = if config.hosted {
        crate::host::kernel_machine()
    } else {
        arch().1.to_owned()
    };
    let (os, warnings): (String, Vec<&str>) = if config.hosted {
        (
            format!("Doze Containers on {}", crate::host::os_name()),
            Vec::new(),
        )
    } else {
        ("Doze Containers".to_owned(), vec![NETWORK_NOTE])
    };
    x.json(200, &json!({
        "ID": "doze-containers", "Containers": containers.len(), "ContainersRunning": count("running"),
        "ContainersPaused": count("paused"), "ContainersStopped": count("exited") + count("created"),
        "Images": x.engine.images().len(), "Driver": "erofs", "DriverStatus": [["Layers", "EROFS, one image per layer, stacked with overlayfs"]],
        "Plugins": { "Volume": ["local"], "Network": ["bridge", "host", "null"], "Authorization": null, "Log": ["doze"] },
        "MemoryLimit": true, "SwapLimit": false, "CpuCfsPeriod": true, "CpuCfsQuota": true, "CPUShares": true, "CPUSet": true,
        "PidsLimit": true, "IPv4Forwarding": true, "Debug": false, "NFd": 0, "OomKillDisable": false, "NGoroutines": 0,
        "SystemTime": rfc3339_nanos(now_nanos()), "LoggingDriver": "doze", "CgroupDriver": "cgroupfs", "CgroupVersion": "2",
        "NEventsListener": 0, "KernelVersion": kernel(config.hosted), "OperatingSystem": os, "OSVersion": "", "OSType": "linux",
        "Architecture": kernel_arch, "IndexServerAddress": "https://index.docker.io/v1/",
        "RegistryConfig": registry_config(&kept),
        "NCPU": cpus, "MemTotal": memory, "GenericResources": null,
        "DockerRootDir": config.data.display().to_string(), "HttpProxy": shown(proxy.http.as_ref()), "HttpsProxy": shown(proxy.https.as_ref()),
        "NoProxy": proxy.direct.join(","), "Name": name,
        "Labels": [], "ExperimentalBuild": false, "ServerVersion": SERVER_VERSION,
        "Runtimes": { "doze": { "path": "doze-guest" } }, "DefaultRuntime": "doze",
        "Swarm": { "NodeID": "", "NodeAddr": "", "LocalNodeState": "inactive", "ControlAvailable": false, "Error": "", "RemoteManagers": null },
        "LiveRestoreEnabled": true, "Isolation": "", "InitBinary": "docker-init",
        "ContainerdCommit": { "ID": "" }, "RuncCommit": { "ID": "" }, "InitCommit": { "ID": "" },
        "SecurityOptions": ["name=seccomp,profile=builtin", "name=cgroupns"], "Warnings": warnings,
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
    // The builder's volume is counted as the build cache below.
    let mut all_volumes = x.engine.volumes();
    all_volumes.retain(|(v, _)| !crate::build::kit::is_managed(&v.labels));
    let volumes: Vec<_> = all_volumes
        .iter()
        .map(|(v, users)| {
            super::volumes::volume_json(v, Some((users.len(), sizes.get(&v.name).copied())))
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
    let (build_cache, cache_bytes) = build_cache(x.engine, disk.build_cache_bytes);
    let usage = |active: usize, items: &[serde_json::Value], total: u64, reclaimable: u64| json!({ "ActiveCount": active, "TotalCount": items.len(), "TotalSize": total, "Reclaimable": reclaimable, "Items": items });
    x.json(200, &json!({
        "LayersSize": disk.images_bytes, "Images": images, "Containers": containers, "Volumes": volumes, "BuildCache": build_cache,
        "ImageUsage": usage(active_images, &images, disk.images_bytes, disk.reclaimable_bytes),
        "ContainerUsage": usage(up, &containers, disk.containers_bytes, 0),
        "VolumeUsage": usage(active_volumes, &volumes, disk.volumes_bytes, idle_volumes),
        "BuildCacheUsage": usage(0, &build_cache, cache_bytes, cache_bytes),
    }))
}

/// BuildKit's cache as Docker's `BuildCache`: one entry, its size as last measured (just before the builder last
/// stopped), and when that was. Until BuildKit has said it, what its volume holds (`on_disk`). Nothing is woken to
/// say it.
fn build_cache<F: Fs>(
    engine: &std::sync::Arc<crate::engine::Engine<F>>,
    on_disk: u64,
) -> (Vec<serde_json::Value>, u64) {
    let of_volume = || crate::build::kit::CacheFigure {
        bytes: on_disk,
        at_ms: crate::util::now_ms(),
    };
    let figure = engine.builder_cache().unwrap_or_else(of_volume);
    let Some(figure) = Some(figure).filter(|c| c.bytes > 0) else {
        return (Vec::new(), 0);
    };
    let at = crate::util::rfc3339_nanos(u128::from(figure.at_ms) * 1_000_000);
    let entry = json!({
        "ID": "doze-builder",
        "Parents": [],
        "Type": "regular",
        "Description": format!("BuildKit's cache in the engine's builder, as measured at {at}"),
        "InUse": false,
        "Shared": false,
        "Size": figure.bytes,
        "CreatedAt": at,
        "LastUsedAt": at,
        "UsageCount": 0,
    });
    (vec![entry], figure.bytes)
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
    let (past, live, number) = x.engine.subscribe_numbered(replay.then_some(0));
    let engine = Arc::clone(x.engine);
    x.stream("application/json", |out, probe| {
        // A client that goes ends the subscription, which ends the `recv` below: nothing here wakes to look.
        let ender = Arc::clone(&engine);
        let _watch = super::gone::when_gone(probe, move || ender.unsubscribe(number));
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
            // With `until`, the one wake is at that time; without, none until something happens.
            let next = match filter.ends_in(now) {
                Some(left) => live.recv_timeout(left),
                None => live.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            #[cfg(test)]
            crate::testkit::wakes::woke(&engine, "docker events");
            match next {
                Ok(happening) => {
                    if let Some(event) = message(&happening).filter(|e| filter.matches(e)) {
                        out.write_all(&event.to_line())?;
                        out.flush()?;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                // The subscription was ended: the client has gone.
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
            }
        }
    });
}
