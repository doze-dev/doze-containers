//! A Docker client's create body as the engine's own request.

use std::collections::BTreeMap;

use doze_containers_proto::control::Sleep;
use doze_dockerapi::ApiError;
use doze_dockerapi::body::{ContainerCreateRequest, HostConfig};
use doze_dockerapi::parse::{BindSource, parse_bind};
use doze_runspec::{
    ContainerRequest, Device, HealthOverride, Mount, NetworkMode, Propagation, Resources,
    RestartPolicy, Ulimit, parse_port_spec,
};

use super::hostoptions;
use crate::engine::CreateSpec;

use doze_containers_proto::labels::COMPOSE_PROJECT;

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::BadRequest(e.to_string())
}

fn propagation(text: Option<&str>) -> Result<Option<Propagation>, ApiError> {
    text.filter(|t| !t.is_empty())
        .map(Propagation::parse)
        .transpose()
        .map_err(bad)
}

fn binds(host: &HostConfig, mounts: &mut Vec<Mount>) -> Result<(), ApiError> {
    for spec in &host.binds {
        let bind = parse_bind(spec)?;
        mounts.push(match bind.source {
            BindSource::HostPath(source) => Mount::Bind {
                source,
                target: bind.target,
                read_only: bind.read_only,
                propagation: propagation(bind.propagation.as_deref())?,
            },
            BindSource::Volume(name) => Mount::Volume {
                name: Some(name),
                target: bind.target,
                read_only: bind.read_only,
                nocopy: bind.no_copy,
                subpath: None,
            },
            BindSource::Anonymous => Mount::Volume {
                name: None,
                target: bind.target,
                read_only: bind.read_only,
                nocopy: bind.no_copy,
                subpath: None,
            },
        });
    }
    for mount in &host.mounts {
        let (target, read_only) = (mount.target.clone(), mount.read_only);
        mounts.push(match mount.r#type.as_str() {
            "bind" => Mount::Bind { source: mount.source.clone(), target, read_only, propagation: propagation(mount.bind_options.as_ref().map(|o| o.propagation.as_str()))? },
            "volume" => {
                let options = mount.volume_options.clone().unwrap_or_default();
                let name = Some(mount.source.clone()).filter(|s| !s.is_empty());
                Mount::Volume { name, target, read_only, nocopy: options.no_copy, subpath: Some(options.subpath).filter(|s| !s.is_empty()) }
            }
            "tmpfs" => {
                let options = mount.tmpfs_options.clone().unwrap_or_default();
                Mount::Tmpfs { target, size_bytes: options.size_bytes, mode: options.mode, read_only }
            }
            other => return Err(ApiError::BadRequest(format!("invalid mount config for type \"{other}\": Doze Containers has bind, volume and tmpfs mounts"))),
        });
    }
    Ok(())
}

fn ports(host: &HostConfig) -> Result<Vec<doze_runspec::PortMapping>, ApiError> {
    let mut out = Vec::new();
    for (key, bindings) in &host.port_bindings {
        for binding in bindings.iter().flatten() {
            // `HostPort: "0"` is "any free port" to Moby, as an empty one is: the Docker client of Moby 29 sends
            // it for every port it publishes without one (Testcontainers' `ExposedPorts`, so its Ryuk).
            let port = match binding.host_port.as_str() {
                "0" => "",
                port => port,
            };
            let host_part = match (binding.host_ip.as_str(), port) {
                ("", port) => format!("{port}:"),
                (ip, port) if ip.contains(':') => format!("[{ip}]:{port}:"),
                (ip, port) => format!("{ip}:{port}:"),
            };
            out.extend(parse_port_spec(&format!("{host_part}{key}")).map_err(bad)?);
        }
    }
    Ok(out)
}

fn restart(host: &HostConfig) -> Result<RestartPolicy, ApiError> {
    let retries = u32::try_from(host.restart_policy.maximum_retry_count).unwrap_or(0);
    Ok(match host.restart_policy.name.as_str() {
        "" | "no" => RestartPolicy::No,
        "always" => RestartPolicy::Always,
        "unless-stopped" => RestartPolicy::UnlessStopped,
        "on-failure" => RestartPolicy::OnFailure {
            max_retries: retries,
        },
        other => {
            return Err(ApiError::BadRequest(format!(
                "invalid restart policy: unknown policy '{other}'; use one of 'no', 'always', 'on-failure', or 'unless-stopped'"
            )));
        }
    })
}

/// `--cpus`, or what `--cpu-quota` of a period comes to: Docker's period is 100 ms when none is given, and a quota
/// of zero or less is no limit.
fn cpus(host: &HostConfig) -> i64 {
    if host.nano_cpus != 0 || host.cpu_quota <= 0 {
        return host.nano_cpus;
    }
    let period = if host.cpu_period > 0 {
        host.cpu_period
    } else {
        100_000
    };
    host.cpu_quota.saturating_mul(1_000_000_000) / period
}

fn resources(host: &HostConfig) -> Resources {
    Resources {
        memory: host.memory,
        memory_swap: host.memory_swap,
        memory_reservation: host.memory_reservation,
        nano_cpus: cpus(host),
        cpu_shares: host.cpu_shares,
        cpuset_cpus: host.cpuset_cpus.clone(),
        pids_limit: host.pids_limit,
        shm_size: Some(host.shm_size).filter(|s| *s != 0),
        oom_score_adj: i32::try_from(host.oom_score_adj).unwrap_or(0),
        oom_kill_disable: host.oom_kill_disable.unwrap_or(false),
    }
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned()).filter(|s| !s.is_empty())
}

/// The engine's request for a Docker create body.
///
/// # Errors
/// A 400 in Docker's words for what Docker would refuse.
pub(crate) fn spec(
    name: Option<String>,
    body: &ContainerCreateRequest,
    raw: serde_json::Value,
) -> Result<CreateSpec, ApiError> {
    let (config, host) = (&body.config, &body.host_config);
    hostoptions::check(host)?;
    let mut mounts = Vec::new();
    binds(host, &mut mounts)?;
    for target in config.volumes.keys() {
        if !mounts.iter().any(|m| m.target() == target) {
            mounts.push(Mount::Volume {
                name: None,
                target: target.clone(),
                read_only: false,
                nocopy: false,
                subpath: None,
            });
        }
    }
    let mut request = process(config);
    request.group_add.clone_from(&host.group_add);
    request.init = host.init;
    request.privileged = host.privileged;
    request.read_only_rootfs = host.readonly_rootfs;
    request.cap_add.clone_from(&host.cap_add);
    request.cap_drop.clone_from(&host.cap_drop);
    request.security_opts.clone_from(&host.security_opt);
    if hostoptions::opens_system_paths(host) {
        request
            .security_opts
            .push("systempaths=unconfined".to_owned());
    }
    request.sysctls.clone_from(&host.sysctls);
    request.ulimits = host
        .ulimits
        .iter()
        .map(|u| Ulimit {
            name: u.name.clone(),
            soft: u.soft,
            hard: u.hard,
        })
        .collect();
    request.resources = resources(host);
    request.mounts = mounts;
    request.tmpfs.clone_from(&host.tmpfs);
    request.devices = devices(host);
    request.extra_hosts.clone_from(&host.extra_hosts);
    request.dns.clone_from(&host.dns);
    request.dns_search.clone_from(&host.dns_search);
    request.dns_options.clone_from(&host.dns_options);
    request.network_mode = NetworkMode::parse(&host.network_mode);
    networking(&mut request, body);
    request.ports = ports(host)?;
    request.restart = restart(host)?;
    request.links.clone_from(&host.links);
    let stack = config.labels.get(COMPOSE_PROJECT).cloned();
    let bind_must_exist = host
        .mounts
        .iter()
        .filter(|m| m.r#type == "bind" && !creates_source(m))
        .map(|m| m.source.clone())
        .collect();
    Ok(CreateSpec {
        name,
        image: config.image.clone(),
        request,
        // Its label decides, as for every create (`Engine::create`).
        sleep: Sleep::Default,
        stack,
        auto_remove: host.auto_remove,
        docker: Some(raw),
        bind_must_exist,
    })
}

/// Whether a `--mount` bind asks for a missing source to be made, as `-v` always does: Docker's
/// `BindOptions.CreateMountpoint`, which Compose sends for a long-syntax volume (`bind.create_host_path`, on by
/// default there).
fn creates_source(mount: &doze_dockerapi::body::Mount) -> bool {
    mount
        .bind_options
        .as_ref()
        .is_some_and(|options| options.create_mountpoint)
}

fn devices(host: &HostConfig) -> Vec<Device> {
    let one = |d: &doze_dockerapi::body::DeviceMapping| Device {
        host_path: d.path_on_host.clone(),
        container_path: d.path_in_container.clone(),
        permissions: d.cgroup_permissions.clone(),
    };
    host.devices.iter().map(one).collect()
}

/// The networks named at create (Compose names every one, with the service's name as an alias on each): the one
/// the mode names is the first, the others follow in name order, as Docker connects them.
fn networking(request: &mut ContainerRequest, body: &ContainerCreateRequest) {
    let host = &body.host_config;
    let endpoints = &body.networking_config.endpoints_config;
    if let Some(first) = endpoints.get(&host.network_mode) {
        request.network_aliases.clone_from(&first.aliases);
        request.mac_address = some(&first.mac_address);
        if let Some(ipam) = &first.ipam_config {
            request.ipv4_address = some(&ipam.ipv4_address);
            request.ipv6_address = some(&ipam.ipv6_address);
        }
    }
    if matches!(
        request.network_mode,
        NetworkMode::Named(_) | NetworkMode::Bridge
    ) {
        request.extra_networks = endpoints
            .keys()
            .filter(|name| {
                **name != host.network_mode && !(host.network_mode.is_empty() && *name == "bridge")
            })
            .cloned()
            .collect();
    }
}

/// The half of a request that Docker's `Config` holds: the process and its names.
fn process(config: &doze_dockerapi::body::ContainerConfig) -> ContainerRequest {
    let healthcheck = config.healthcheck.as_ref().map(|h| HealthOverride {
        test: h.test.clone(),
        interval: h.interval,
        timeout: h.timeout,
        start_period: h.start_period,
        start_interval: h.start_interval,
        retries: h.retries,
    });
    ContainerRequest {
        command: config.cmd.as_ref().map(|c| c.0.clone()),
        entrypoint: config.entrypoint.as_ref().map(|c| c.0.clone()),
        env: config.env.clone(),
        user: some(&config.user),
        working_dir: some(&config.working_dir),
        hostname: some(&config.hostname),
        domainname: some(&config.domainname),
        tty: config.tty,
        open_stdin: config.open_stdin,
        labels: config.labels.clone(),
        stop_signal: some(&config.stop_signal),
        stop_timeout: config.stop_timeout,
        expose: config.exposed_ports.keys().cloned().collect(),
        healthcheck,
        ..ContainerRequest::default()
    }
}

/// The labels of a container as Docker clients see them: its own, and while it sleeps the one that says so,
/// because its state still reads `running`.
pub(crate) fn labels(record: &crate::state::ContainerRecord) -> BTreeMap<String, String> {
    let mut labels = record.request.labels.clone();
    if record.asleep {
        labels.insert("dev.doze.state".to_owned(), "sleeping".to_owned());
    }
    labels
}

#[cfg(test)]
#[path = "create_tests.rs"]
mod tests;
