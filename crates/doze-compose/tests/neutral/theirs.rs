//! Compose's canonical JSON into the neutral form.

use doze_compose::parse_duration;
use serde_json::Value;

use super::Flat;

/// `config` writes a literal `$` as `$$`; this undoes that in every string.
pub(crate) fn unescape(value: &mut Value) {
    match value {
        Value::String(s) => *s = s.replace("$$", "$"),
        Value::Array(items) => items.iter_mut().for_each(unescape),
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (key, mut inner) in entries {
                unescape(&mut inner);
                map.insert(key.replace("$$", "$"), inner);
            }
        }
        _ => {}
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(text).collect())
        .unwrap_or_default()
}

fn entries(v: &Value) -> impl Iterator<Item = (&String, &Value)> {
    v.as_object().into_iter().flatten()
}

fn items(v: &Value) -> impl Iterator<Item = (usize, &Value)> {
    v.as_array().into_iter().flatten().enumerate()
}

fn number(v: &Value) -> Option<String> {
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    };
    n.map(|n| n.to_string())
}

/// A duration: its length, and the text Compose printed (ours must print the same).
fn duration(f: &mut Flat, key: String, v: &Value) {
    if let Some(text) = v.as_str() {
        let nanos = parse_duration(text).map(|d| d.as_nanos());
        f.put(
            key,
            format!(
                "{}ns ({text})",
                nanos.map_or("?".to_owned(), |n| n.to_string())
            ),
        );
    }
}

pub(crate) fn project(config: &Value) -> Flat {
    let mut f = Flat::default();
    f.opt("name", text(&config["name"]));
    for (name, s) in entries(&config["services"]) {
        let at = format!("services.{name}");
        f.put(&at, "on");
        plain(&mut f, &at, s);
        lists(&mut f, &at, s);
        maps(&mut f, &at, s);
        build(&mut f, &at, &s["build"]);
        mounts(&mut f, &at, s);
        lifecycle(&mut f, &at, s);
        deploy(&mut f, &at, &s["deploy"]);
        references(&mut f, &at, s);
    }
    top(&mut f, config);
    f
}

fn plain(f: &mut Flat, at: &str, s: &Value) {
    let keys = [
        "image",
        "restart",
        "user",
        "working_dir",
        "stop_signal",
        "hostname",
        "domainname",
        "container_name",
        "network_mode",
        "pull_policy",
        "platform",
        "pid",
        "ipc",
        "scale",
        "oom_score_adj",
        "mem_limit",
        "mem_reservation",
        "memswap_limit",
        "shm_size",
    ];
    for key in keys {
        f.opt(format!("{at}.{key}"), text(&s[key]));
    }
    for key in ["init", "privileged", "read_only", "tty", "stdin_open"] {
        f.flag(format!("{at}.{key}"), s[key] == Value::Bool(true));
    }
    f.opt(format!("{at}.cpus"), number(&s["cpus"]));
    duration(
        f,
        format!("{at}.stop_grace_period"),
        &s["stop_grace_period"],
    );
    for key in ["command", "entrypoint"] {
        if s[key].is_array() {
            f.put(
                format!("{at}.{key}"),
                serde_json::to_string(&s[key]).unwrap(),
            );
        }
    }
}

fn lists(f: &mut Flat, at: &str, s: &Value) {
    let keys = [
        "tmpfs",
        "expose",
        "dns",
        "dns_search",
        "dns_opt",
        "cap_add",
        "cap_drop",
        "profiles",
        "security_opt",
        "links",
        "volumes_from",
        "label_file",
    ];
    for key in keys {
        f.list(format!("{at}.{key}"), &strings(&s[key]));
    }
    let mut hosts = strings(&s["extra_hosts"]);
    hosts.sort();
    f.list(format!("{at}.extra_hosts"), &hosts);
}

fn maps(f: &mut Flat, at: &str, s: &Value) {
    for key in ["labels", "annotations", "sysctls"] {
        for (k, v) in entries(&s[key]) {
            f.put(format!("{at}.{key}.{k}"), text(v).unwrap_or_default());
        }
    }
    for (k, v) in entries(&s["environment"]) {
        f.put(
            format!("{at}.environment.{k}"),
            text(v).unwrap_or_else(|| "<not passed>".to_owned()),
        );
    }
    for (k, v) in entries(&s["ulimits"]) {
        let (soft, hard) = match v.as_object() {
            Some(_) => (text(&v["soft"]), text(&v["hard"])),
            None => (text(v), text(v)),
        };
        f.put(
            format!("{at}.ulimits.{k}"),
            format!("{}:{}", soft.unwrap_or_default(), hard.unwrap_or_default()),
        );
    }
    f.opt(
        format!("{at}.logging.driver"),
        text(&s["logging"]["driver"]),
    );
    for (k, v) in entries(&s["logging"]["options"]) {
        f.put(
            format!("{at}.logging.options.{k}"),
            text(v).unwrap_or_default(),
        );
    }
    for (k, v) in entries(&s["networks"]) {
        f.put(format!("{at}.networks.{k}"), "joined");
        f.list(
            format!("{at}.networks.{k}.aliases"),
            &strings(&v["aliases"]),
        );
        f.opt(
            format!("{at}.networks.{k}.ipv4_address"),
            text(&v["ipv4_address"]),
        );
        f.opt(
            format!("{at}.networks.{k}.ipv6_address"),
            text(&v["ipv6_address"]),
        );
    }
}

fn build(f: &mut Flat, at: &str, b: &Value) {
    if !b.is_object() {
        return;
    }
    for key in [
        "context",
        "dockerfile",
        "dockerfile_inline",
        "target",
        "network",
    ] {
        f.opt(format!("{at}.build.{key}"), text(&b[key]));
    }
    for (k, v) in entries(&b["args"]) {
        f.put(format!("{at}.build.args.{k}"), text(v).unwrap_or_default());
    }
    for (k, v) in entries(&b["additional_contexts"]) {
        f.put(
            format!("{at}.build.additional_contexts.{k}"),
            text(v).unwrap_or_default(),
        );
    }
    for (i, secret) in items(&b["secrets"]) {
        f.opt(
            format!("{at}.build.secrets[{i}].source"),
            text(&secret["source"]),
        );
        f.opt(
            format!("{at}.build.secrets[{i}].target"),
            text(&secret["target"]),
        );
    }
}

fn mounts(f: &mut Flat, at: &str, s: &Value) {
    for (i, p) in items(&s["ports"]) {
        for key in [
            "host_ip",
            "published",
            "target",
            "protocol",
            "mode",
            "name",
            "app_protocol",
        ] {
            f.opt(format!("{at}.ports[{i}].{key}"), text(&p[key]));
        }
    }
    for (i, v) in items(&s["volumes"]) {
        let v_at = format!("{at}.volumes[{i}]");
        for key in ["type", "source", "target"] {
            f.opt(format!("{v_at}.{key}"), text(&v[key]));
        }
        f.flag(
            format!("{v_at}.read_only"),
            v["read_only"] == Value::Bool(true),
        );
        // Compose prints the bind section without `create_host_path` when it is true (the default).
        let creates = v["bind"].is_object() && v["bind"]["create_host_path"] != Value::Bool(false);
        f.flag(format!("{v_at}.bind.create_host_path"), creates);
        f.opt(
            format!("{v_at}.bind.propagation"),
            text(&v["bind"]["propagation"]),
        );
        f.opt(format!("{v_at}.bind.selinux"), text(&v["bind"]["selinux"]));
        f.flag(
            format!("{v_at}.volume.nocopy"),
            v["volume"]["nocopy"] == Value::Bool(true),
        );
        f.opt(
            format!("{v_at}.volume.subpath"),
            text(&v["volume"]["subpath"]),
        );
        f.opt(format!("{v_at}.tmpfs.size"), text(&v["tmpfs"]["size"]));
        f.opt(format!("{v_at}.tmpfs.mode"), text(&v["tmpfs"]["mode"]));
    }
    for (i, d) in items(&s["devices"]) {
        for key in ["source", "target", "permissions"] {
            f.opt(format!("{at}.devices[{i}].{key}"), text(&d[key]));
        }
    }
}

fn lifecycle(f: &mut Flat, at: &str, s: &Value) {
    for (name, d) in entries(&s["depends_on"]) {
        let d_at = format!("{at}.depends_on.{name}");
        f.opt(format!("{d_at}.condition"), text(&d["condition"]));
        f.flag(format!("{d_at}.restart"), d["restart"] == Value::Bool(true));
        f.flag(
            format!("{d_at}.required"),
            d["required"] == Value::Bool(true),
        );
    }
    let h = &s["healthcheck"];
    if !h.is_object() {
        return;
    }
    f.list(format!("{at}.healthcheck.test"), &strings(&h["test"]));
    for key in ["interval", "timeout", "start_period", "start_interval"] {
        duration(f, format!("{at}.healthcheck.{key}"), &h[key]);
    }
    f.opt(format!("{at}.healthcheck.retries"), text(&h["retries"]));
    f.flag(
        format!("{at}.healthcheck.disable"),
        h["disable"] == Value::Bool(true),
    );
}

fn deploy(f: &mut Flat, at: &str, d: &Value) {
    f.opt(format!("{at}.deploy.replicas"), text(&d["replicas"]));
    f.opt(format!("{at}.deploy.mode"), text(&d["mode"]));
    for side in ["limits", "reservations"] {
        let r = &d["resources"][side];
        let r_at = format!("{at}.deploy.resources.{side}");
        f.opt(format!("{r_at}.cpus"), number(&r["cpus"]));
        f.opt(format!("{r_at}.memory"), text(&r["memory"]));
        f.opt(format!("{r_at}.pids"), text(&r["pids"]));
        for (i, device) in items(&r["devices"]) {
            let d_at = format!("{r_at}.devices[{i}]");
            f.list(
                format!("{d_at}.capabilities"),
                &strings(&device["capabilities"]),
            );
            f.list(
                format!("{d_at}.device_ids"),
                &strings(&device["device_ids"]),
            );
            f.opt(format!("{d_at}.driver"), text(&device["driver"]));
            let count =
                text(&device["count"]).map(|c| if c == "-1" { "all".to_owned() } else { c });
            f.opt(format!("{d_at}.count"), count);
            for (k, v) in entries(&device["options"]) {
                f.put(format!("{d_at}.options.{k}"), text(v).unwrap_or_default());
            }
        }
    }
    let p = &d["restart_policy"];
    f.opt(
        format!("{at}.deploy.restart_policy.condition"),
        text(&p["condition"]),
    );
    f.opt(
        format!("{at}.deploy.restart_policy.max_attempts"),
        text(&p["max_attempts"]),
    );
    duration(f, format!("{at}.deploy.restart_policy.delay"), &p["delay"]);
    duration(
        f,
        format!("{at}.deploy.restart_policy.window"),
        &p["window"],
    );
}

fn references(f: &mut Flat, at: &str, s: &Value) {
    for section in ["secrets", "configs"] {
        for (i, r) in items(&s[section]) {
            for key in ["source", "target", "uid", "gid", "mode"] {
                f.opt(format!("{at}.{section}[{i}].{key}"), text(&r[key]));
            }
        }
    }
}

fn top(f: &mut Flat, config: &Value) {
    for section in ["networks", "volumes", "configs", "secrets"] {
        for (key, r) in entries(&config[section]) {
            let at = format!("{section}.{key}");
            f.opt(format!("{at}.name"), text(&r["name"]));
            f.flag(format!("{at}.external"), r["external"] == Value::Bool(true));
            f.flag(format!("{at}.internal"), r["internal"] == Value::Bool(true));
            f.flag(
                format!("{at}.attachable"),
                r["attachable"] == Value::Bool(true),
            );
            for field in ["driver", "file", "content", "environment"] {
                f.opt(format!("{at}.{field}"), text(&r[field]));
            }
            for (k, v) in entries(&r["driver_opts"]) {
                f.put(format!("{at}.driver_opts.{k}"), text(v).unwrap_or_default());
            }
            for (k, v) in entries(&r["labels"]) {
                f.put(format!("{at}.labels.{k}"), text(v).unwrap_or_default());
            }
            for (i, pool) in items(&r["ipam"]["config"]) {
                for field in ["subnet", "ip_range", "gateway"] {
                    f.opt(format!("{at}.ipam.config[{i}].{field}"), text(&pool[field]));
                }
            }
        }
    }
}
