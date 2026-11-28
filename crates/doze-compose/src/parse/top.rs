//! The top level: the project and its networks, volumes, configs and secrets.

use std::collections::BTreeMap;

use crate::error::{Error, WarningKind};
use crate::model::{FileObject, Ipam, IpamPool, Network, Project, Volume};
use crate::node::Node;

use super::{Cx, Obj, child, item, service};

/// Reads the merged document. `name` and `directory` were settled by the loader.
pub(crate) fn project(cx: &mut Cx<'_>, root: &Node, directory: &str) -> Result<Project, Error> {
    let mut o = Obj::new(cx, root, "")?;
    let mut p = Project {
        name: cx.project.to_owned(),
        directory: directory.to_owned(),
        ..Project::default()
    };
    o.text(cx, "name")?;
    if let Some(version) = o.raw("version") {
        cx.text(version, "version")?;
        cx.warn(version, "version", WarningKind::ObsoleteVersion);
    }
    if let Some(node) = o.raw("services") {
        let path = "services".to_owned();
        for (name, n) in cx.map(node, &path)? {
            check_name(cx, n, &path, name)?;
            p.services.insert(
                name.clone(),
                service::service(cx, name, n, &child(&path, name))?,
            );
        }
    }
    if let Some((node, path)) = o.get("networks") {
        for (key, n) in cx.map(node, &path)? {
            check_name(cx, n, &path, key)?;
            p.networks
                .insert(key.clone(), network(cx, key, n, &child(&path, key))?);
        }
    }
    if let Some((node, path)) = o.get("volumes") {
        for (key, n) in cx.map(node, &path)? {
            check_name(cx, n, &path, key)?;
            p.volumes
                .insert(key.clone(), volume(cx, key, n, &child(&path, key))?);
        }
    }
    if let Some((node, path)) = o.get("configs") {
        for (key, n) in cx.map(node, &path)? {
            check_name(cx, n, &path, key)?;
            p.configs.insert(
                key.clone(),
                file_object(cx, key, n, &child(&path, key), false)?,
            );
        }
    }
    if let Some((node, path)) = o.get("secrets") {
        for (key, n) in cx.map(node, &path)? {
            check_name(cx, n, &path, key)?;
            p.secrets.insert(
                key.clone(),
                file_object(cx, key, n, &child(&path, key), true)?,
            );
        }
    }
    if let Some((node, path)) = o.get("models") {
        for (key, n) in cx.map(node, &path)? {
            check_name(cx, n, &path, key)?;
            p.models.insert(key.clone(), n.to_json());
        }
    }
    o.finish(cx, Some(&mut p.extensions));
    Ok(p)
}

/// `external: true`, or the old `external: {name: x}`. Gives whether it is external and the old-style name.
fn external(cx: &mut Cx<'_>, o: &mut Obj<'_>) -> Result<(bool, Option<String>), Error> {
    let Some((node, path)) = o.get("external") else {
        return Ok((false, None));
    };
    if node.as_map().is_none() {
        return Ok((cx.boolean(node, &path)?, None));
    }
    let mut e = Obj::new(cx, node, &path)?;
    let name = e.text(cx, "name")?;
    if name.is_some() {
        cx.warn(
            node,
            &path,
            WarningKind::Deprecated("external.name".to_owned()),
        );
    }
    e.finish(cx, None);
    Ok((true, name))
}

/// The name on the engine: the explicit one, the key itself when external, else `<project>_<key>`.
fn resource_name(cx: &Cx<'_>, key: &str, explicit: Option<String>, external: bool) -> String {
    match explicit {
        Some(name) => name,
        None if external => key.to_owned(),
        None => format!("{}_{key}", cx.project),
    }
}

fn network(cx: &mut Cx<'_>, key: &str, node: &Node, path: &str) -> Result<Network, Error> {
    if node.is_null() {
        return Ok(Network {
            name: resource_name(cx, key, None, false),
            ..Network::default()
        });
    }
    let mut o = Obj::new(cx, node, path)?;
    let (external, old_name) = external(cx, &mut o)?;
    let name = o.text(cx, "name")?.or(old_name);
    let mut net = Network {
        name: resource_name(cx, key, name, external),
        driver: o.text(cx, "driver")?,
        driver_opts: o.options(cx, "driver_opts")?,
        external,
        internal: o.boolean(cx, "internal")?.unwrap_or(false),
        attachable: o.boolean(cx, "attachable")?.unwrap_or(false),
        enable_ipv6: o.boolean(cx, "enable_ipv6")?,
        enable_ipv4: o.boolean(cx, "enable_ipv4")?,
        ipam: None,
        labels: o.string_map(cx, "labels")?,
        extensions: BTreeMap::new(),
    };
    if let Some((n, p)) = o.get("ipam") {
        net.ipam = Some(ipam(cx, n, &p)?);
    }
    o.finish(cx, Some(&mut net.extensions));
    Ok(net)
}

fn ipam(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Ipam, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let mut ipam = Ipam {
        driver: o.text(cx, "driver")?,
        config: Vec::new(),
        options: o.string_map(cx, "options")?,
    };
    if let Some((n, p)) = o.get("config") {
        for (i, pool) in cx.seq(n, &p)?.iter().enumerate() {
            let mut c = Obj::new(cx, pool, &item(&p, i))?;
            ipam.config.push(IpamPool {
                subnet: c.text(cx, "subnet")?,
                ip_range: c.text(cx, "ip_range")?,
                gateway: c.text(cx, "gateway")?,
                aux_addresses: c.string_map(cx, "aux_addresses")?,
            });
            c.finish(cx, None);
        }
    }
    o.finish(cx, None);
    Ok(ipam)
}

fn volume(cx: &mut Cx<'_>, key: &str, node: &Node, path: &str) -> Result<Volume, Error> {
    if node.is_null() {
        return Ok(Volume {
            name: resource_name(cx, key, None, false),
            ..Volume::default()
        });
    }
    let mut o = Obj::new(cx, node, path)?;
    let (external, old_name) = external(cx, &mut o)?;
    let name = o.text(cx, "name")?.or(old_name);
    let mut vol = Volume {
        name: resource_name(cx, key, name, external),
        driver: o.text(cx, "driver")?,
        driver_opts: o.options(cx, "driver_opts")?,
        external,
        labels: o.string_map(cx, "labels")?,
        extensions: BTreeMap::new(),
    };
    o.finish(cx, Some(&mut vol.extensions));
    let conflict = [
        ("driver", vol.driver.is_some()),
        ("driver_opts", !vol.driver_opts.is_empty()),
        ("labels", !vol.labels.is_empty()),
    ];
    if let Some((what, _)) = conflict.iter().find(|(_, set)| external && *set) {
        let message =
            format!("an external volume cannot also set `{what}`: Compose does not create it");
        return Err(cx.invalid(node, path, message));
    }
    Ok(vol)
}

fn file_object(
    cx: &mut Cx<'_>,
    key: &str,
    node: &Node,
    path: &str,
    secret: bool,
) -> Result<FileObject, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let (external, old_name) = external(cx, &mut o)?;
    let name = o.text(cx, "name")?.or(old_name);
    let mut object = FileObject {
        name: resource_name(cx, key, name, external),
        file: o.text(cx, "file")?,
        environment: o.text(cx, "environment")?,
        content: o.text(cx, "content")?,
        external,
        labels: o.string_map(cx, "labels")?,
        driver: o.text(cx, "driver")?,
        driver_opts: o.options(cx, "driver_opts")?,
        template_driver: o.text(cx, "template_driver")?,
        extensions: BTreeMap::new(),
    };
    o.finish(cx, Some(&mut object.extensions));
    let sources = [
        object.file.is_some(),
        object.environment.is_some(),
        object.content.is_some(),
    ];
    let given = sources.iter().any(|s| *s);
    if sources.iter().filter(|s| **s).count() > 1 {
        let message = "`file`, `environment` and `content` are mutually exclusive";
        return Err(cx.invalid(node, path, message));
    }
    if secret && object.content.is_some() {
        let message =
            "a secret has no `content`: use `file` or `environment` (a config can have content)";
        return Err(cx.invalid(node, &child(path, "content"), message));
    }
    if !given && !external && object.driver.is_none() {
        let message = "expected one of `file`, `environment`, `content` or `external: true`";
        return Err(cx.invalid(node, path, message));
    }
    Ok(object)
}

/// The names of services and of top-level resources: letters, digits, `.`, `_` and `-`.
fn check_name(cx: &Cx<'_>, node: &Node, path: &str, name: &str) -> Result<(), Error> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if name.is_empty() || !name.chars().all(allowed) {
        let message =
            format!("{name:?} is not a valid name: use only letters, digits, `.`, `_` and `-`");
        return Err(cx.invalid(node, &child(path, name), message));
    }
    Ok(())
}
