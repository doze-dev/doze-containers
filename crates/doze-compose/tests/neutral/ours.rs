//! A [`Project`] into the neutral form.

use std::collections::BTreeMap;

use doze_compose::{
    Build, Condition, Deploy, DeviceCount, Files, MountKind, Project, Service,
    container_environment,
};

use super::Flat;

/// What the normaliser needs besides the project.
pub(crate) struct Around<'a> {
    pub(crate) env: &'a BTreeMap<String, String>,
    pub(crate) files: &'a dyn Files,
    /// Whether a top-level resource is in Compose's output (`config` leaves out the ones no service uses).
    pub(crate) keep: &'a dyn Fn(&str, &str) -> bool,
}

/// The neutral form, or the error from resolving a service's environment.
pub(crate) fn project(p: &Project, around: &Around<'_>) -> Result<Flat, doze_compose::Error> {
    let mut f = Flat::default();
    f.put("name", &p.name);
    for (name, s) in &p.services {
        let at = format!("services.{name}");
        f.put(&at, "on");
        plain(&mut f, &at, s);
        lists(&mut f, &at, s);
        maps(&mut f, &at, s);
        environment(&mut f, &at, s, around)?;
        if let Some(b) = &s.build {
            build(&mut f, &at, b);
        }
        mounts(&mut f, &at, s);
        lifecycle(&mut f, &at, s);
        if let Some(d) = &s.deploy {
            deploy(&mut f, &at, d);
        }
        references(&mut f, &at, s);
    }
    top(&mut f, p, around);
    Ok(f)
}

fn plain(f: &mut Flat, at: &str, s: &Service) {
    let texts = [
        ("image", &s.image),
        ("restart", &s.restart),
        ("user", &s.user),
        ("working_dir", &s.working_dir),
        ("stop_signal", &s.stop_signal),
        ("hostname", &s.hostname),
        ("domainname", &s.domainname),
        ("container_name", &s.container_name),
        ("network_mode", &s.network_mode),
        ("pull_policy", &s.pull_policy),
        ("platform", &s.platform),
        ("pid", &s.pid),
        ("ipc", &s.ipc),
    ];
    for (key, value) in texts {
        f.opt(format!("{at}.{key}"), value.as_ref());
    }
    let sizes = [
        ("mem_limit", s.mem_limit),
        ("mem_reservation", s.mem_reservation),
        ("memswap_limit", s.memswap_limit),
        ("shm_size", s.shm_size),
    ];
    for (key, value) in sizes {
        // Compose leaves out a size of zero, which it reads as "not set".
        f.opt(format!("{at}.{key}"), value.filter(|size| size.0 != 0));
    }
    let flags = [
        ("init", s.init),
        ("privileged", s.privileged),
        ("read_only", s.read_only),
        ("tty", s.tty),
        ("stdin_open", s.stdin_open),
    ];
    for (key, value) in flags {
        f.flag(format!("{at}.{key}"), value == Some(true));
    }
    f.opt(format!("{at}.scale"), s.scale);
    f.opt(
        format!("{at}.oom_score_adj"),
        s.oom_score_adj.filter(|score| *score != 0),
    );
    f.opt(format!("{at}.cpus"), s.cpus);
    f.duration(format!("{at}.stop_grace_period"), s.stop_grace_period);
    for (key, value) in [("command", &s.command), ("entrypoint", &s.entrypoint)] {
        f.opt(
            format!("{at}.{key}"),
            value
                .as_ref()
                .map(|words| serde_json::to_string(words).unwrap()),
        );
    }
}

fn lists(f: &mut Flat, at: &str, s: &Service) {
    let all = [
        ("tmpfs", &s.tmpfs),
        ("expose", &s.expose),
        ("dns", &s.dns),
        ("dns_search", &s.dns_search),
        ("dns_opt", &s.dns_opt),
        ("cap_add", &s.cap_add),
        ("cap_drop", &s.cap_drop),
        ("profiles", &s.profiles),
        ("security_opt", &s.security_opt),
        ("links", &s.links),
        ("volumes_from", &s.volumes_from),
        ("label_file", &s.label_file),
    ];
    for (key, value) in all {
        f.list(format!("{at}.{key}"), value);
    }
    let mut hosts: Vec<String> = s
        .extra_hosts
        .iter()
        .map(|h| format!("{}={}", h.host, h.address))
        .collect();
    hosts.sort();
    f.list(format!("{at}.extra_hosts"), &hosts);
}

fn maps(f: &mut Flat, at: &str, s: &Service) {
    for (key, map) in [
        ("labels", &s.labels),
        ("annotations", &s.annotations),
        ("sysctls", &s.sysctls),
    ] {
        for (k, v) in map {
            f.put(format!("{at}.{key}.{k}"), v);
        }
    }
    for (k, v) in &s.ulimits {
        f.put(
            format!("{at}.ulimits.{k}"),
            format!("{}:{}", v.soft, v.hard),
        );
    }
    if let Some(logging) = &s.logging {
        f.opt(format!("{at}.logging.driver"), logging.driver.as_ref());
        for (k, v) in &logging.options {
            f.put(format!("{at}.logging.options.{k}"), v);
        }
    }
    for (k, v) in &s.networks {
        f.put(format!("{at}.networks.{k}"), "joined");
        f.list(format!("{at}.networks.{k}.aliases"), &v.aliases);
        f.opt(
            format!("{at}.networks.{k}.ipv4_address"),
            v.ipv4_address.as_ref(),
        );
        f.opt(
            format!("{at}.networks.{k}.ipv6_address"),
            v.ipv6_address.as_ref(),
        );
    }
}

/// The environment as Compose shows it: resolved, with the names that will not be passed marked.
fn environment(
    f: &mut Flat,
    at: &str,
    s: &Service,
    around: &Around<'_>,
) -> Result<(), doze_compose::Error> {
    for (k, v) in container_environment(s, around.env, around.files)? {
        f.put(format!("{at}.environment.{k}"), v);
    }
    for (k, v) in &s.environment {
        if v.is_none() && !around.env.contains_key(k) {
            f.put(format!("{at}.environment.{k}"), "<not passed>");
        }
    }
    Ok(())
}

fn build(f: &mut Flat, at: &str, b: &Build) {
    f.put(format!("{at}.build.context"), &b.context);
    f.opt(format!("{at}.build.dockerfile"), b.dockerfile.as_ref());
    f.opt(
        format!("{at}.build.dockerfile_inline"),
        b.dockerfile_inline.as_ref(),
    );
    f.opt(format!("{at}.build.target"), b.target.as_ref());
    f.opt(format!("{at}.build.network"), b.network.as_ref());
    for (k, v) in &b.args {
        f.opt(format!("{at}.build.args.{k}"), v.as_ref());
    }
    for (k, v) in &b.additional_contexts {
        f.put(format!("{at}.build.additional_contexts.{k}"), v);
    }
    for (i, secret) in b.secrets.iter().enumerate() {
        f.put(format!("{at}.build.secrets[{i}].source"), &secret.source);
        f.opt(
            format!("{at}.build.secrets[{i}].target"),
            secret.target.as_ref(),
        );
    }
}

fn mounts(f: &mut Flat, at: &str, s: &Service) {
    for (i, p) in s.ports.iter().enumerate() {
        let p_at = format!("{at}.ports[{i}]");
        f.opt(format!("{p_at}.host_ip"), p.host_ip.as_ref());
        f.opt(format!("{p_at}.published"), p.published.as_ref());
        f.opt(
            format!("{p_at}.target"),
            Some(p.target).filter(|target| *target != 0),
        );
        f.put(format!("{p_at}.protocol"), &p.protocol);
        f.put(format!("{p_at}.mode"), &p.mode);
        f.opt(format!("{p_at}.name"), p.name.as_ref());
        f.opt(format!("{p_at}.app_protocol"), p.app_protocol.as_ref());
    }
    for (i, v) in s.volumes.iter().enumerate() {
        let v_at = format!("{at}.volumes[{i}]");
        let kind = match v.kind {
            MountKind::Bind => "bind",
            MountKind::Volume => "volume",
            MountKind::Tmpfs => "tmpfs",
            MountKind::Npipe => "npipe",
            MountKind::Cluster => "cluster",
            MountKind::Image => "image",
        };
        f.put(format!("{v_at}.type"), kind);
        f.opt(format!("{v_at}.source"), v.source.as_ref());
        f.put(format!("{v_at}.target"), &v.target);
        f.flag(format!("{v_at}.read_only"), v.read_only);
        if let Some(bind) = &v.bind {
            f.flag(
                format!("{v_at}.bind.create_host_path"),
                bind.create_host_path,
            );
            f.opt(
                format!("{v_at}.bind.propagation"),
                bind.propagation.as_ref(),
            );
            f.opt(format!("{v_at}.bind.selinux"), bind.selinux.as_ref());
        }
        if let Some(volume) = &v.volume {
            f.flag(format!("{v_at}.volume.nocopy"), volume.nocopy);
            f.opt(format!("{v_at}.volume.subpath"), volume.subpath.as_ref());
        }
        if let Some(tmpfs) = &v.tmpfs {
            f.opt(
                format!("{v_at}.tmpfs.size"),
                tmpfs.size.filter(|size| size.0 != 0),
            );
            f.opt(format!("{v_at}.tmpfs.mode"), tmpfs.mode);
        }
    }
    for (i, d) in s.devices.iter().enumerate() {
        f.opt(
            format!("{at}.devices[{i}].source"),
            Some(&d.source).filter(|s| !s.is_empty()),
        );
        f.put(format!("{at}.devices[{i}].target"), &d.target);
        f.put(format!("{at}.devices[{i}].permissions"), &d.permissions);
    }
}

fn lifecycle(f: &mut Flat, at: &str, s: &Service) {
    for (name, d) in &s.depends_on {
        let d_at = format!("{at}.depends_on.{name}");
        let condition = match d.condition {
            Condition::ServiceStarted => "service_started",
            Condition::ServiceHealthy => "service_healthy",
            Condition::ServiceCompletedSuccessfully => "service_completed_successfully",
        };
        f.put(format!("{d_at}.condition"), condition);
        f.flag(format!("{d_at}.restart"), d.restart);
        f.flag(format!("{d_at}.required"), d.required);
    }
    let Some(h) = &s.healthcheck else { return };
    f.list(format!("{at}.healthcheck.test"), &h.test);
    f.duration(format!("{at}.healthcheck.interval"), h.interval);
    f.duration(format!("{at}.healthcheck.timeout"), h.timeout);
    f.duration(format!("{at}.healthcheck.start_period"), h.start_period);
    f.duration(format!("{at}.healthcheck.start_interval"), h.start_interval);
    f.opt(format!("{at}.healthcheck.retries"), h.retries);
    f.flag(format!("{at}.healthcheck.disable"), h.disable);
}

fn deploy(f: &mut Flat, at: &str, d: &Deploy) {
    f.opt(format!("{at}.deploy.replicas"), d.replicas);
    f.opt(format!("{at}.deploy.mode"), d.mode.as_ref());
    let resources = d.resources.clone().unwrap_or_default();
    for (side, spec) in [
        ("limits", resources.limits),
        ("reservations", resources.reservations),
    ] {
        let Some(spec) = spec else { continue };
        let r_at = format!("{at}.deploy.resources.{side}");
        f.opt(format!("{r_at}.cpus"), spec.cpus);
        f.opt(format!("{r_at}.memory"), spec.memory);
        f.opt(format!("{r_at}.pids"), spec.pids);
        for (i, device) in spec.devices.iter().enumerate() {
            let d_at = format!("{r_at}.devices[{i}]");
            f.list(format!("{d_at}.capabilities"), &device.capabilities);
            f.list(format!("{d_at}.device_ids"), &device.device_ids);
            f.opt(format!("{d_at}.driver"), device.driver.as_ref());
            f.opt(
                format!("{d_at}.count"),
                device.count.map(|c| match c {
                    DeviceCount::All => "all".to_owned(),
                    DeviceCount::Count(n) => n.to_string(),
                }),
            );
            for (k, v) in &device.options {
                f.put(format!("{d_at}.options.{k}"), v);
            }
        }
    }
    let Some(p) = &d.restart_policy else { return };
    f.opt(
        format!("{at}.deploy.restart_policy.condition"),
        p.condition.as_ref(),
    );
    f.opt(
        format!("{at}.deploy.restart_policy.max_attempts"),
        p.max_attempts,
    );
    f.duration(format!("{at}.deploy.restart_policy.delay"), p.delay);
    f.duration(format!("{at}.deploy.restart_policy.window"), p.window);
}

fn references(f: &mut Flat, at: &str, s: &Service) {
    for (section, list) in [("secrets", &s.secrets), ("configs", &s.configs)] {
        for (i, r) in list.iter().enumerate() {
            let r_at = format!("{at}.{section}[{i}]");
            f.put(format!("{r_at}.source"), &r.source);
            f.opt(format!("{r_at}.target"), r.target.as_ref());
            f.opt(format!("{r_at}.uid"), r.uid.as_ref());
            f.opt(format!("{r_at}.gid"), r.gid.as_ref());
            f.opt(format!("{r_at}.mode"), r.mode.map(|m| format!("{m:04o}")));
        }
    }
}

fn top(f: &mut Flat, p: &Project, around: &Around<'_>) {
    for (key, n) in p
        .networks
        .iter()
        .filter(|(k, _)| (around.keep)("networks", k))
    {
        let at = format!("networks.{key}");
        f.put(format!("{at}.name"), &n.name);
        f.flag(format!("{at}.external"), n.external);
        f.flag(format!("{at}.internal"), n.internal);
        f.flag(format!("{at}.attachable"), n.attachable);
        f.opt(format!("{at}.driver"), n.driver.as_ref());
        labels(f, &at, &n.driver_opts, &n.labels);
        for (i, pool) in n
            .ipam
            .iter()
            .flat_map(|ipam| ipam.config.iter().enumerate())
        {
            f.opt(
                format!("{at}.ipam.config[{i}].subnet"),
                pool.subnet.as_ref(),
            );
            f.opt(
                format!("{at}.ipam.config[{i}].ip_range"),
                pool.ip_range.as_ref(),
            );
            f.opt(
                format!("{at}.ipam.config[{i}].gateway"),
                pool.gateway.as_ref(),
            );
        }
    }
    for (key, v) in p
        .volumes
        .iter()
        .filter(|(k, _)| (around.keep)("volumes", k))
    {
        let at = format!("volumes.{key}");
        f.put(format!("{at}.name"), &v.name);
        f.flag(format!("{at}.external"), v.external);
        f.opt(format!("{at}.driver"), v.driver.as_ref());
        labels(f, &at, &v.driver_opts, &v.labels);
    }
    for (section, objects) in [("configs", &p.configs), ("secrets", &p.secrets)] {
        for (key, o) in objects.iter().filter(|(k, _)| (around.keep)(section, k)) {
            let at = format!("{section}.{key}");
            f.put(format!("{at}.name"), &o.name);
            f.flag(format!("{at}.external"), o.external);
            f.opt(format!("{at}.driver"), o.driver.as_ref());
            f.opt(format!("{at}.file"), o.file.as_ref());
            f.opt(format!("{at}.content"), o.content.as_ref());
            f.opt(format!("{at}.environment"), o.environment.as_ref());
            labels(f, &at, &o.driver_opts, &o.labels);
        }
    }
}

fn labels(
    f: &mut Flat,
    at: &str,
    driver_opts: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
) {
    for (k, v) in driver_opts {
        f.put(format!("{at}.driver_opts.{k}"), v);
    }
    for (k, v) in labels {
        f.put(format!("{at}.labels.{k}"), v);
    }
}
