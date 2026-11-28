//! The structured keys of a service that are neither mounts nor deploy.

use std::collections::BTreeMap;

use crate::error::Error;
use crate::model::{
    Condition, Dependency, Device, EnvFile, ExtraHost, FileReference, Healthcheck, Logging,
    ServiceNetwork, Ulimit,
};
use crate::node::{Kind, Node, Val};

use super::{Cx, Obj, child, item};

pub(super) fn env_files(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Vec<EnvFile>, Error> {
    let plain = |p: String| EnvFile {
        path: p,
        required: true,
        format: None,
    };
    let Val::Seq(items) = &node.val else {
        return Ok(vec![plain(cx.text(node, path)?)]);
    };
    let mut out = Vec::new();
    for (i, n) in items.iter().enumerate() {
        let at = item(path, i);
        if n.as_map().is_none() {
            out.push(plain(cx.text(n, &at)?));
            continue;
        }
        let mut o = Obj::new(cx, n, &at)?;
        let file = o.text(cx, "path")?;
        let required = o.boolean(cx, "required")?.unwrap_or(true);
        let format = o.text(cx, "format")?;
        o.finish(cx, None);
        let file = file.ok_or_else(|| cx.invalid(n, &at, "an env_file entry needs a `path`"))?;
        out.push(EnvFile {
            path: file,
            required,
            format,
        });
    }
    Ok(out)
}

pub(super) fn logging(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Logging, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let logging = Logging {
        driver: o.text(cx, "driver")?,
        options: o.options(cx, "options")?,
    };
    o.finish(cx, None);
    Ok(logging)
}

pub(super) fn ulimits(
    cx: &mut Cx<'_>,
    node: &Node,
    path: &str,
) -> Result<BTreeMap<String, Ulimit>, Error> {
    let mut out = BTreeMap::new();
    for (name, n) in cx.map(node, path)? {
        let at = child(path, name);
        let limit = if n.as_map().is_some() {
            let mut o = Obj::new(cx, n, &at)?;
            let (soft, hard) = (o.int(cx, "soft")?, o.int(cx, "hard")?);
            o.finish(cx, None);
            match (soft, hard) {
                (Some(soft), Some(hard)) => Ulimit { soft, hard },
                _ => {
                    return Err(cx.invalid(
                        n,
                        &at,
                        "a ulimit mapping needs both `soft` and `hard`",
                    ));
                }
            }
        } else {
            let both = cx.int(n, &at)?;
            Ulimit {
                soft: both,
                hard: both,
            }
        };
        out.insert(name.clone(), limit);
    }
    Ok(out)
}

/// `source[:target[:permissions]]`, or the long form with those three keys.
pub(super) fn devices(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Vec<Device>, Error> {
    let mut out = Vec::new();
    for (i, n) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        if n.as_map().is_some() {
            let mut o = Obj::new(cx, n, &at)?;
            let source = o.text(cx, "source")?;
            let target = o.text(cx, "target")?;
            let permissions = o.text(cx, "permissions")?;
            o.finish(cx, None);
            let source = source.ok_or_else(|| cx.invalid(n, &at, "a device needs a `source`"))?;
            let target = target.unwrap_or_else(|| source.clone());
            out.push(Device {
                source,
                target,
                permissions: permissions.unwrap_or_else(rwm),
            });
            continue;
        }
        let text = cx.text(n, &at)?;
        // As Compose splits it: one, two or three parts, with no check on what the third says.
        let parts: Vec<&str> = text.split(':').collect();
        let device = match parts.as_slice() {
            [source] => Device {
                source: (*source).to_owned(),
                target: (*source).to_owned(),
                permissions: rwm(),
            },
            [source, target] => Device {
                source: (*source).to_owned(),
                target: (*target).to_owned(),
                permissions: rwm(),
            },
            [source, target, permissions] => Device {
                source: (*source).to_owned(),
                target: (*target).to_owned(),
                permissions: (*permissions).to_owned(),
            },
            _ => {
                let message = "expected a device as source[:target[:permissions]]; use the long form for a path with colons";
                return Err(cx.invalid(n, &at, message));
            }
        };
        out.push(device);
    }
    Ok(out)
}

fn rwm() -> String {
    "rwm".to_owned()
}

pub(super) fn networks(
    cx: &mut Cx<'_>,
    node: &Node,
    path: &str,
) -> Result<BTreeMap<String, ServiceNetwork>, Error> {
    let mut out = BTreeMap::new();
    if let Val::Seq(items) = &node.val {
        for (i, n) in items.iter().enumerate() {
            out.insert(cx.text(n, &item(path, i))?, ServiceNetwork::default());
        }
        return Ok(out);
    }
    let Val::Map(entries) = &node.val else {
        return Err(cx.expected(node, path, "a list of network names or a mapping"));
    };
    for (name, n) in entries {
        let mut net = ServiceNetwork::default();
        if !n.is_null() {
            let mut o = Obj::new(cx, n, &child(path, name))?;
            net.aliases = o.strings(cx, "aliases")?;
            net.ipv4_address = o.text(cx, "ipv4_address")?;
            net.ipv6_address = o.text(cx, "ipv6_address")?;
            net.link_local_ips = o.strings(cx, "link_local_ips")?;
            net.mac_address = o.text(cx, "mac_address")?;
            let number = |n: &Node, p: &str| match cx.text(n, p) {
                Ok(_) => Err(cx.expected(n, p, "a whole number")),
                Err(_) => cx.int(n, p),
            };
            net.priority = o.opt("priority", number)?;
            net.gw_priority = o.opt("gw_priority", number)?;
            net.interface_name = o.text(cx, "interface_name")?;
            net.driver_opts = o.options(cx, "driver_opts")?;
            o.finish(cx, Some(&mut net.extensions));
        }
        out.insert(name.clone(), net);
    }
    Ok(out)
}

/// `host:address` or `host=address` in a list, or a mapping of host to one address or a list of them.
pub(super) fn extra_hosts(cx: &Cx<'_>, node: &Node, path: &str) -> Result<Vec<ExtraHost>, Error> {
    let mut pairs: Vec<(String, String, String)> = Vec::new();
    match &node.val {
        Val::Seq(items) => {
            for (i, n) in items.iter().enumerate() {
                let at = item(path, i);
                let text = cx.text(n, &at)?;
                let (host, addresses) = text
                    .split_once('=')
                    .or_else(|| text.split_once(':'))
                    .ok_or_else(|| cx.invalid(n, &at, "expected host=address or host:address"))?;
                for address in addresses.split(',') {
                    pairs.push((host.to_owned(), address.to_owned(), at.clone()));
                }
            }
        }
        Val::Map(entries) => {
            for (host, n) in entries {
                let at = child(path, host);
                let addresses = if n.is_null() {
                    vec![String::new()]
                } else {
                    cx.string_or_strings(n, &at)?
                };
                pairs.extend(addresses.into_iter().map(|a| (host.clone(), a, at.clone())));
            }
        }
        Val::Scalar(_) => {
            return Err(cx.expected(node, path, "a list of host=address or a mapping"));
        }
    }
    let mut out = Vec::new();
    for (host, address, at) in pairs {
        if host.is_empty() || host.contains([':', '=']) {
            return Err(cx.invalid(node, &at, format!("{host:?} is not a host name")));
        }
        let bare = address
            .strip_prefix('[')
            .and_then(|a| a.strip_suffix(']'))
            .filter(|a| !a.is_empty());
        out.push(ExtraHost {
            host,
            address: bare.unwrap_or(&address).to_owned(),
        });
    }
    Ok(out)
}

/// References to top-level secrets or configs: a name, or the long form.
pub(super) fn file_references(
    cx: &mut Cx<'_>,
    node: &Node,
    path: &str,
    secret: bool,
) -> Result<Vec<FileReference>, Error> {
    let mut out = Vec::new();
    for (i, n) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        let mut reference = FileReference::default();
        if n.as_map().is_some() {
            let mut o = Obj::new(cx, n, &at)?;
            let source = o.text(cx, "source")?;
            reference.target = o.text(cx, "target")?;
            reference.uid = o.text(cx, "uid")?;
            reference.gid = o.text(cx, "gid")?;
            reference.mode = o.mode(cx, "mode")?;
            o.finish(cx, None);
            // Compose reads a missing source as an empty name, and then finds nothing by that name.
            let unnamed = || {
                let mut error = cx.invalid(n, &at, "a `source` is needed: which one is meant?");
                error.kind = crate::error::ErrorKind::Reference;
                error
            };
            reference.source = source.ok_or_else(unnamed)?;
        } else {
            reference.source = cx.text(n, &at)?;
        }
        if secret && reference.target.is_none() {
            reference.target = Some(format!("/run/secrets/{}", reference.source));
        }
        out.push(reference);
    }
    Ok(out)
}

pub(super) fn depends_on(
    cx: &mut Cx<'_>,
    node: &Node,
    path: &str,
) -> Result<BTreeMap<String, Dependency>, Error> {
    let started = Dependency {
        condition: Condition::ServiceStarted,
        restart: false,
        required: true,
    };
    let mut out = BTreeMap::new();
    if let Val::Seq(items) = &node.val {
        for (i, n) in items.iter().enumerate() {
            out.insert(cx.text(n, &item(path, i))?, started);
        }
        return Ok(out);
    }
    let Val::Map(entries) = &node.val else {
        return Err(cx.expected(node, path, "a list of service names or a mapping"));
    };
    for (name, n) in entries {
        let at = child(path, name);
        let mut o = Obj::new(cx, n, &at)?;
        let mut dependency = started;
        if let Some((c, c_path)) = o.get("condition") {
            dependency.condition = match c.text() {
                Some("service_started") => Condition::ServiceStarted,
                Some("service_healthy") => Condition::ServiceHealthy,
                Some("service_completed_successfully") => Condition::ServiceCompletedSuccessfully,
                _ => {
                    let what = "service_started, service_healthy or service_completed_successfully";
                    return Err(cx.unreadable(c, &c_path, &[Kind::Str], what));
                }
            };
        }
        dependency.restart = o.boolean(cx, "restart")?.unwrap_or(false);
        dependency.required = o.boolean(cx, "required")?.unwrap_or(true);
        o.finish(cx, None);
        out.insert(name.clone(), dependency);
    }
    Ok(out)
}

pub(super) fn healthcheck(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Healthcheck, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let mut check = Healthcheck::default();
    if let Some((test, test_path)) = o.get("test") {
        check.test = if test.as_seq().is_some() {
            let words = cx.strings(test, &test_path)?;
            let first = words.first().map(String::as_str);
            if !matches!(first, None | Some("NONE" | "CMD" | "CMD-SHELL")) {
                let message = "expected a list that starts with CMD, CMD-SHELL or NONE";
                return Err(cx.invalid(test, &test_path, message));
            }
            words
        } else {
            vec!["CMD-SHELL".to_owned(), cx.text(test, &test_path)?]
        };
    }
    check.interval = o.duration(cx, "interval")?;
    check.timeout = o.duration(cx, "timeout")?;
    check.retries = o.uint(cx, "retries")?;
    check.start_period = o.duration(cx, "start_period")?;
    check.start_interval = o.duration(cx, "start_interval")?;
    check.disable = o.boolean(cx, "disable")?.unwrap_or(false);
    o.finish(cx, None);
    Ok(check)
}
