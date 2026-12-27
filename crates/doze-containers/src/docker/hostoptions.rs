//! What a Docker client's create asks for that this engine does not do, or may not have meant as it is written.
//!
//! An option that costs only speed or memory is taken with a warning (`Warnings`, which `docker run` prints), so that
//! the commands and Compose files people have go on working. One whose promise would be false is refused in plain words.
//!
//! `crates/doze-dockerapi/spec/host-options.tsv` says the same of every field of `HostConfig`, those that are taken and
//! change nothing among them. The coverage page is made from it, and `src/tests/hostoptions.rs` sends each of its
//! examples to the API and compares the answers.

use doze_containers_proto::labels;
use doze_dockerapi::ApiError;
use doze_dockerapi::body::{ContainerCreateRequest, HostConfig};
use doze_runspec::Resources;

/// Which parts of the host, or of another container, a namespace option may name, and the words that refuse each.
struct Space {
    host: &'static str,
    container: &'static str,
}

const PROCESSES: Space = Space {
    host: "give a container the host's processes (`--pid host`): each has a process namespace of its own",
    container: "share another container's processes (`--pid container:...`): `docker exec` runs a program beside them",
};

/// The most seconds a container may be given to become ready: a bare number up to this may have been meant as seconds.
const SECONDS_MOST: u64 = 3600;

fn refused(what: &str) -> ApiError {
    ApiError::NotImplemented(format!("Doze Containers does not {what}"))
}

fn invalid(text: String) -> ApiError {
    ApiError::BadRequest(text)
}

impl Space {
    /// Refuses `mode` when it names the host or a container.
    fn check(&self, mode: &str) -> Result<(), ApiError> {
        if mode == "host" {
            return Err(refused(self.host));
        }
        if mode.starts_with("container:") {
            return Err(refused(self.container));
        }
        Ok(())
    }
}

/// The namespaces. A user namespace of `host` is what every container here has: nothing is remapped.
fn namespaces(host: &HostConfig) -> Result<(), ApiError> {
    PROCESSES.check(&host.pid_mode)?;
    match host.pid_mode.as_str() {
        "" | "private" => {}
        other => return Err(invalid(format!("invalid PID mode: {other}"))),
    }
    match host.ipc_mode.as_str() {
        "" | "private" | "shareable" | "host" => {}
        "none" => {
            return Err(refused(
                "leave out a container's shared memory (`--ipc none`): each has its own",
            ));
        }
        mode if mode.starts_with("container:") => {
            return Err(refused(
                "share another container's shared memory (`--ipc container:...`): each has its own",
            ));
        }
        other => return Err(invalid(format!("invalid IPC mode: {other}"))),
    }
    match host.uts_mode.as_str() {
        "" => {}
        "host" => {
            return Err(refused(
                "give a container the host's name (`--uts host`): `--hostname` sets its own",
            ));
        }
        other => return Err(invalid(format!("invalid UTS mode: {other}"))),
    }
    match host.cgroupns_mode.as_str() {
        "" | "private" => {}
        "host" => {
            return Err(refused(
                "give a container the host's cgroups (`--cgroupns host`): each has a cgroup namespace of its own",
            ));
        }
        other => return Err(invalid(format!("invalid cgroup namespace mode: {other}"))),
    }
    match host.userns_mode.as_str() {
        "" | "host" => {}
        other => return Err(invalid(format!("invalid user namespace mode: {other}"))),
    }
    if !host.cgroup.is_empty() {
        return Err(refused("run a container in another container's cgroup"));
    }
    Ok(())
}

/// What runs the container, where its files are, and where its output goes.
fn drivers(host: &HostConfig) -> Result<(), ApiError> {
    // `runc` is the name Docker's default runtime has: who asks for it asks for the default.
    if !matches!(
        host.runtime.as_str(),
        "" | "doze" | "runc" | "io.containerd.runc.v2"
    ) {
        let name = &host.runtime;
        return Err(invalid(format!("unknown or invalid runtime name: {name}")));
    }
    if !matches!(host.isolation.as_str(), "" | "default") {
        let name = &host.isolation;
        return Err(invalid(format!("invalid isolation '{name}' on linux")));
    }
    if !host.storage_opt.is_empty() {
        return Err(refused(
            "limit the size of a container's files (`--storage-opt`)",
        ));
    }
    local_driver(&host.volume_driver)?;
    for mount in &host.mounts {
        let driver = mount
            .volume_options
            .as_ref()
            .and_then(|o| o.driver_config.as_ref());
        let Some(driver) = driver else { continue };
        local_driver(&driver.name)?;
        if !driver.options.is_empty() {
            return Err(refused(
                "mount a volume from elsewhere (`volume-opt`, such as NFS): a volume is a folder on the engine's disk",
            ));
        }
    }
    match host.log_config.r#type.as_str() {
        "" | "json-file" | "local" | "doze" | "none" => Ok(()),
        other => Err(refused(&format!(
            "send a container's output to the log driver \"{other}\": it keeps the output itself, for `docker logs`"
        ))),
    }
}

/// Docker's words for a volume driver that is not there.
fn local_driver(name: &str) -> Result<(), ApiError> {
    if matches!(name, "" | "local") {
        return Ok(());
    }
    Err(ApiError::NotFound(format!("plugin \"{name}\" not found")))
}

/// Whether the client opened every path the engine hides or protects, which is how the docker CLI sends
/// `--security-opt systempaths=unconfined`.
pub(super) fn opens_system_paths(host: &HostConfig) -> bool {
    let empty = |list: &Option<Vec<String>>| list.as_ref().is_some_and(Vec::is_empty);
    !host.privileged && empty(&host.masked_paths) && empty(&host.readonly_paths)
}

/// The hidden and the protected paths: the engine's own lists, or none at all.
fn system_paths(host: &HostConfig) -> Result<(), ApiError> {
    let same = |list: &Option<Vec<String>>, ours: &[&str]| {
        list.as_ref()
            .is_none_or(|l| l.len() == ours.len() && ours.iter().all(|p| l.iter().any(|x| x == p)))
    };
    let ours = same(&host.masked_paths, &doze_runspec::MASKED_PATHS)
        && same(&host.readonly_paths, &doze_runspec::READ_ONLY_PATHS);
    if host.privileged || ours || opens_system_paths(host) {
        return Ok(());
    }
    Err(refused(
        "take a list of its own of paths to hide or protect: `--security-opt systempaths=unconfined` opens them all",
    ))
}

/// The options of a `--mount` that this engine does not carry out.
fn mounts(host: &HostConfig) -> Result<(), ApiError> {
    for mount in &host.mounts {
        let bind = mount.bind_options.as_ref();
        if bind.is_some_and(|b| {
            b.non_recursive || b.read_only_non_recursive || b.read_only_force_recursive
        }) {
            return Err(refused(
                "treat the mounts inside a folder it mounts apart from the folder (`bind-recursive`)",
            ));
        }
        if mount
            .tmpfs_options
            .as_ref()
            .is_some_and(|t| !t.options.is_empty())
        {
            return Err(refused(
                "take further options with `--mount type=tmpfs`: `--tmpfs PATH:OPTIONS` does",
            ));
        }
    }
    Ok(())
}

/// Devices, and limits on them.
fn devices(host: &HostConfig) -> Result<(), ApiError> {
    if let Some(device) = host.devices.first() {
        let path = &device.path_on_host;
        return Err(refused(&format!(
            "give a container a device of the host (`--device {path}`)"
        )));
    }
    if !host.device_cgroup_rules.is_empty() {
        return Err(refused(
            "give a container access to more devices (`--device-cgroup-rule`)",
        ));
    }
    let rates = [
        &host.blkio_device_read_bps,
        &host.blkio_device_write_bps,
        &host.blkio_device_read_iops,
        &host.blkio_device_write_iops,
    ];
    if rates.iter().any(|r| !r.is_empty()) {
        return Err(refused(
            "limit how fast a container reads or writes a disk (`--device-read-bps` and its like)",
        ));
    }
    if host.cpu_realtime_period != 0 || host.cpu_realtime_runtime != 0 {
        return Err(refused(
            "give a container real-time CPU time (`--cpu-rt-runtime`)",
        ));
    }
    if !matches!(host.cpuset_mems.as_str(), "" | "0") {
        let asked = &host.cpuset_mems;
        return Err(invalid(format!(
            "Requested memory nodes are not available - requested {asked}, available: 0"
        )));
    }
    match host.memory_swappiness {
        None | Some(-1..=100) => Ok(()),
        Some(other) => Err(invalid(format!(
            "Invalid value: {other}, valid memory swappiness range is 0-100"
        ))),
    }
}

/// Refuses what this engine does not do.
///
/// # Errors
/// 501 naming the option, or Docker's own error for a value Docker refuses too.
pub(super) fn check(host: &HostConfig) -> Result<(), ApiError> {
    namespaces(host)?;
    drivers(host)?;
    mounts(host)?;
    system_paths(host)?;
    devices(host)
}

/// The size of `/dev/shm` for `--ipc host` without a `--shm-size`: half of `memory` (bytes), which is what a Linux
/// host's own has. The instructions of browsers and of machine learning tools ask for `--ipc host` to get that room.
pub(super) fn shared_memory(host: &HostConfig, memory: u64, resources: &mut Resources) {
    if host.ipc_mode == "host" && host.shm_size == 0 && memory > 0 {
        resources.shm_size = i64::try_from(memory / 2).ok();
    }
}

/// What a create says of what it was asked for and does not do: Docker's own words where Docker, on a kernel without
/// the feature, says the same.
pub(super) fn warnings(body: &ContainerCreateRequest) -> Vec<String> {
    let host = &body.host_config;
    let mut all = Vec::new();
    let mut say = |when: bool, text: &str| {
        if when {
            all.push(text.to_owned());
        }
    };
    say(
        !host.device_requests.is_empty(),
        "This engine gives a container no graphics card and no other device: --gpus is accepted and does nothing.",
    );
    say(
        host.ipc_mode == "host",
        "Doze Containers gives every container shared memory of its own: --ipc host makes /dev/shm large, and shares nothing with the host.",
    );
    say(
        host.oom_kill_disable == Some(true),
        "Your kernel does not support OomKillDisable. OomKillDisable discarded.",
    );
    say(
        host.memory_swappiness.is_some_and(|s| s >= 0),
        "Your kernel does not support memory swappiness capabilities or the cgroup is not mounted. Memory swappiness discarded.",
    );
    say(
        host.blkio_weight != 0,
        "Your kernel does not support Block I/O weight or the cgroup is not mounted. Weight discarded.",
    );
    say(
        !host.blkio_weight_device.is_empty(),
        "Your kernel does not support Block I/O weight_device or the cgroup is not mounted. Weight-device discarded.",
    );
    say(
        !host.cgroup_parent.is_empty(),
        "Doze Containers keeps every container in a cgroup of its own: the parent cgroup is not used.",
    );
    say(
        host.log_config.r#type == "none",
        "Doze Containers keeps every container's newest output: the log driver \"none\" is not used.",
    );
    let within = body.config.labels.get(labels::READY_WITHIN);
    let bare = within.and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(n) = bare.filter(|n| *n <= SECONDS_MOST) {
        let label = labels::READY_WITHIN;
        all.push(format!(
            "{label}={n} is {n} milliseconds: write {label}={n}s for seconds, or {label}={n}ms to say so."
        ));
    }
    all
}
