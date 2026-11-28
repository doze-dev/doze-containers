//! One service: the plain keys here, the structured ones in the sibling modules.

use crate::error::Error;
use crate::model::Service;
use crate::node::{Kind, Node, Val};
use crate::shell::shell_split;

use super::{Cx, Obj, build, deploy, mounts, service_parts as parts};

/// Keys of the specification that are kept as written, without a typed field.
const KEPT: &[&str] = &[
    "attach",
    "blkio_config",
    "cgroup",
    "cgroup_parent",
    "cpu_count",
    "cpu_percent",
    "cpu_period",
    "cpu_quota",
    "cpu_rt_period",
    "cpu_rt_runtime",
    "cpu_shares",
    "cpuset",
    "credential_spec",
    "device_cgroup_rules",
    "external_links",
    "gpus",
    "group_add",
    "isolation",
    "label_file",
    "mac_address",
    "mem_swappiness",
    "models",
    "oom_kill_disable",
    "oom_score_adj",
    "pids_limit",
    "post_start",
    "pre_stop",
    "provider",
    "runtime",
    "storage_opt",
    "use_api_socket",
    "userns_mode",
    "uts",
];

pub(super) fn service(
    cx: &mut Cx<'_>,
    name: &str,
    node: &Node,
    path: &str,
) -> Result<Service, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let mut s = Service {
        name: name.to_owned(),
        ..Service::default()
    };
    identity(cx, &mut o, &mut s)?;
    process(cx, &mut o, &mut s)?;
    limits(cx, &mut o, &mut s)?;
    network(cx, &mut o, &mut s)?;
    storage(cx, &mut o, &mut s)?;
    lifecycle(cx, &mut o, &mut s)?;
    o.keep(KEPT, &mut s.other);
    o.finish(cx, Some(&mut s.extensions));
    Ok(s)
}

fn identity(cx: &mut Cx<'_>, o: &mut Obj<'_>, s: &mut Service) -> Result<(), Error> {
    s.image = o.text(cx, "image")?;
    if let Some((node, path)) = o.get("build") {
        s.build = Some(build::build(cx, node, &path)?);
    }
    s.container_name = o.text(cx, "container_name")?;
    s.hostname = o.text(cx, "hostname")?;
    s.domainname = o.text(cx, "domainname")?;
    s.labels = o.string_map(cx, "labels")?;
    s.annotations = o.string_map(cx, "annotations")?;
    s.profiles = o.strings(cx, "profiles")?;
    s.platform = o.text(cx, "platform")?;
    s.pull_policy = o.opt("pull_policy", |n, p| pull_policy(cx, n, p))?;
    s.restart = o.text(cx, "restart")?;
    s.scale = o.uint(cx, "scale")?;
    Ok(())
}

fn process(cx: &mut Cx<'_>, o: &mut Obj<'_>, s: &mut Service) -> Result<(), Error> {
    s.command = o.opt("command", |n, p| command(cx, n, p))?;
    s.entrypoint = o.opt("entrypoint", |n, p| command(cx, n, p))?;
    s.environment = o.key_values(cx, "environment")?;
    s.env_file = o
        .opt("env_file", |n, p| parts::env_files(cx, n, p))?
        .unwrap_or_default();
    s.user = o.text(cx, "user")?;
    s.working_dir = o.text(cx, "working_dir")?;
    s.stop_signal = o.text(cx, "stop_signal")?;
    s.stop_grace_period = o.duration(cx, "stop_grace_period")?;
    s.init = o.boolean(cx, "init")?;
    s.stdin_open = o.boolean(cx, "stdin_open")?;
    s.tty = o.boolean(cx, "tty")?;
    s.logging = o.opt("logging", |n, p| parts::logging(cx, n, p))?;
    Ok(())
}

fn limits(cx: &mut Cx<'_>, o: &mut Obj<'_>, s: &mut Service) -> Result<(), Error> {
    s.privileged = o.boolean(cx, "privileged")?;
    s.read_only = o.boolean(cx, "read_only")?;
    s.cap_add = o.strings(cx, "cap_add")?;
    s.cap_drop = o.strings(cx, "cap_drop")?;
    s.security_opt = o.strings(cx, "security_opt")?;
    s.sysctls = o.string_map(cx, "sysctls")?;
    s.ulimits = o
        .opt("ulimits", |n, p| parts::ulimits(cx, n, p))?
        .unwrap_or_default();
    s.shm_size = o.bytes(cx, "shm_size")?;
    s.mem_limit = o.bytes(cx, "mem_limit")?;
    s.mem_reservation = o.bytes(cx, "mem_reservation")?;
    s.memswap_limit = o.bytes(cx, "memswap_limit")?;
    s.cpus = o.float(cx, "cpus")?;
    s.pid = o.text(cx, "pid")?;
    s.ipc = o.text(cx, "ipc")?;
    s.devices = o
        .opt("devices", |n, p| parts::devices(cx, n, p))?
        .unwrap_or_default();
    Ok(())
}

fn network(cx: &mut Cx<'_>, o: &mut Obj<'_>, s: &mut Service) -> Result<(), Error> {
    s.ports = o
        .opt("ports", |n, p| mounts::ports(cx, n, p))?
        .unwrap_or_default();
    s.expose = o
        .opt("expose", |n, p| cx.scalars(n, p))?
        .unwrap_or_default();
    if let Some((node, path)) = o.get("networks") {
        s.networks = parts::networks(cx, node, &path)?;
    }
    s.network_mode = o.text(cx, "network_mode")?;
    s.extra_hosts = o
        .opt("extra_hosts", |n, p| parts::extra_hosts(cx, n, p))?
        .unwrap_or_default();
    s.dns = o.string_or_strings(cx, "dns")?;
    s.dns_search = o.string_or_strings(cx, "dns_search")?;
    s.dns_opt = o.strings(cx, "dns_opt")?;
    s.links = o.strings(cx, "links")?;
    Ok(())
}

fn storage(cx: &mut Cx<'_>, o: &mut Obj<'_>, s: &mut Service) -> Result<(), Error> {
    if let Some((node, path)) = o.get("volumes") {
        s.volumes = mounts::volumes(cx, node, &path)?;
    }
    s.tmpfs = o.string_or_strings(cx, "tmpfs")?;
    s.volumes_from = o.strings(cx, "volumes_from")?;
    s.secrets = o
        .opt("secrets", |n, p| parts::file_references(cx, n, p, true))?
        .unwrap_or_default();
    s.configs = o
        .opt("configs", |n, p| parts::file_references(cx, n, p, false))?
        .unwrap_or_default();
    Ok(())
}

fn lifecycle(cx: &mut Cx<'_>, o: &mut Obj<'_>, s: &mut Service) -> Result<(), Error> {
    s.depends_on = o
        .opt("depends_on", |n, p| parts::depends_on(cx, n, p))?
        .unwrap_or_default();
    if let Some((node, path)) = o.get("healthcheck") {
        s.healthcheck = Some(parts::healthcheck(cx, node, &path)?);
    }
    if let Some((node, path)) = o.get("deploy") {
        s.deploy = Some(deploy::deploy(cx, node, &path)?);
    }
    if let Some((node, path)) = o.get("develop") {
        s.develop = Some(deploy::develop(cx, node, &path)?);
    }
    Ok(())
}

/// A command: a string is split into words the way Compose does it; a list is taken as it is.
pub(super) fn command(cx: &Cx<'_>, node: &Node, path: &str) -> Result<Vec<String>, Error> {
    match &node.val {
        Val::Scalar(s) if s.kind == Kind::Str => {
            shell_split(&s.text).map_err(|e| cx.invalid(node, path, e.to_string()))
        }
        Val::Seq(_) => cx.strings(node, path),
        _ => Err(cx.expected(node, path, "a command as a string or a list of strings")),
    }
}

/// `always`, `never`, `build`, `missing` (also written `if_not_present`), `refresh`, `daily`, `weekly` or
/// `every_<duration>`.
fn pull_policy(cx: &Cx<'_>, node: &Node, path: &str) -> Result<String, Error> {
    let policy = cx.text(node, path)?;
    let every = policy.strip_prefix("every_").is_some_and(|rest| {
        let units = rest.split_inclusive(['w', 'd', 'h', 'm', 's']);
        !rest.is_empty()
            && units.into_iter().all(|part| {
                let digits = part.trim_end_matches(['w', 'd', 'h', 'm', 's']);
                digits.len() + 1 == part.len()
                    && !digits.is_empty()
                    && digits.bytes().all(|b| b.is_ascii_digit())
            })
    });
    match policy.as_str() {
        "if_not_present" => Ok("missing".to_owned()),
        "always" | "never" | "build" | "missing" | "refresh" | "daily" | "weekly" => Ok(policy),
        _ if every => Ok(policy),
        _ => {
            let what = "always, never, build, missing, if_not_present, refresh, daily, weekly or every_<duration>";
            Err(cx.expected(node, path, what))
        }
    }
}
