//! The `deploy` and `develop` sections.

use crate::error::Error;
use crate::model::{
    Deploy, Develop, DeviceCount, DeviceRequest, ResourceSpec, Resources, RestartPolicy, WatchRule,
};
use crate::node::{Kind, Node};

use super::{Cx, Obj, Sized, item};

/// Deploy keys of the specification that are kept as written, without a typed field.
const KEPT: &[&str] = &[
    "endpoint_mode",
    "placement",
    "rollback_config",
    "update_config",
];

pub(super) fn deploy(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Deploy, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let mut d = Deploy {
        mode: o.text(cx, "mode")?,
        replicas: o.uint(cx, "replicas")?,
        labels: o.string_map(cx, "labels")?,
        ..Deploy::default()
    };
    if let Some((n, p)) = o.get("resources") {
        let mut r = Obj::new(cx, n, &p)?;
        let mut resources = Resources::default();
        if let Some((n, p)) = r.get("limits") {
            resources.limits = Some(resource_spec(cx, n, &p)?);
        }
        if let Some((n, p)) = r.get("reservations") {
            resources.reservations = Some(resource_spec(cx, n, &p)?);
        }
        r.finish(cx, None);
        d.resources = Some(resources);
    }
    if let Some((n, p)) = o.get("restart_policy") {
        let mut r = Obj::new(cx, n, &p)?;
        d.restart_policy = Some(RestartPolicy {
            condition: r.text(cx, "condition")?,
            delay: r.duration(cx, "delay")?,
            max_attempts: r.uint(cx, "max_attempts")?,
            window: r.duration(cx, "window")?,
        });
        r.finish(cx, None);
    }
    o.keep(KEPT, &mut d.other);
    o.finish(cx, Some(&mut d.extensions));
    Ok(d)
}

fn resource_spec(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<ResourceSpec, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let mut spec = ResourceSpec {
        cpus: o.float(cx, "cpus")?,
        memory: o.bytes(cx, "memory", Sized::Text)?,
        pids: o.int(cx, "pids")?,
        generic_resources: o.raw("generic_resources").map(Node::to_json),
        ..ResourceSpec::default()
    };
    if let Some((n, p)) = o.get("devices") {
        for (i, device) in cx.seq(n, &p)?.iter().enumerate() {
            spec.devices.push(device_request(cx, device, &item(&p, i))?);
        }
    }
    o.finish(cx, None);
    Ok(spec)
}

fn device_request(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<DeviceRequest, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let count = o.opt("count", |n, p| {
        if n.text() == Some("all") {
            return Ok(DeviceCount::All);
        }
        match cx.int(n, p) {
            Ok(-1) => Ok(DeviceCount::All),
            Ok(count) => u64::try_from(count).map(DeviceCount::Count).map_err(|_| {
                cx.unreadable(
                    n,
                    p,
                    &[Kind::Int, Kind::Str],
                    "a number of devices or `all`",
                )
            }),
            Err(_) => Err(cx.unreadable(
                n,
                p,
                &[Kind::Int, Kind::Str],
                "a number of devices or `all`",
            )),
        }
    })?;
    let request = DeviceRequest {
        capabilities: o.strings(cx, "capabilities")?,
        driver: o.text(cx, "driver")?,
        count,
        device_ids: o.strings(cx, "device_ids")?,
        options: o.options(cx, "options")?,
    };
    o.finish(cx, None);
    if node.get("capabilities").is_none() {
        return Err(cx.invalid(
            node,
            path,
            "a device request needs `capabilities`, for example [gpu]",
        ));
    }
    if request.count.is_some() && !request.device_ids.is_empty() {
        return Err(cx.invalid(node, path, "`count` and `device_ids` cannot both be set"));
    }
    Ok(request)
}

pub(super) fn develop(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Develop, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let mut develop = Develop::default();
    if let Some((n, p)) = o.get("watch") {
        for (i, rule) in cx.seq(n, &p)?.iter().enumerate() {
            develop.watch.push(watch_rule(cx, rule, &item(&p, i))?);
        }
    }
    o.finish(cx, Some(&mut develop.extensions));
    Ok(develop)
}

fn watch_rule(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<WatchRule, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let watched = o.text(cx, "path")?;
    let action = o.text(cx, "action")?;
    let rule = WatchRule {
        path: String::new(),
        action: String::new(),
        target: o.text(cx, "target")?,
        ignore: o.string_or_strings(cx, "ignore")?,
        include: o.string_or_strings(cx, "include")?,
        exec: o.raw("exec").map(Node::to_json),
        initial_sync: o.boolean(cx, "initial_sync")?,
    };
    o.finish(cx, None);
    let watched = watched.ok_or_else(|| cx.invalid(node, path, "a watch rule needs a `path`"))?;
    let action = action.ok_or_else(|| cx.invalid(node, path, "a watch rule needs an `action`"))?;
    let known = ["rebuild", "sync", "restart", "sync+restart", "sync+exec"];
    if !known.contains(&action.as_str()) {
        let message = format!(
            "unknown watch action {action:?}: expected one of {}",
            known.join(", ")
        );
        return Err(cx.invalid(node, path, message));
    }
    if action != "rebuild" && rule.target.is_none() {
        let message = format!("a watch rule with the action {action:?} needs a `target`");
        return Err(cx.invalid(node, path, message));
    }
    Ok(WatchRule {
        path: watched,
        action,
        ..rule
    })
}
