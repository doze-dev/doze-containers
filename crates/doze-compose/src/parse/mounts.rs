//! `ports` and `volumes`: the short syntaxes through their parsers, and the long forms.

use crate::error::{Error, WarningKind};
use crate::node::Node;
use crate::ports::{Port, parse_port};
use crate::volumes::{BindOptions, Mount, MountKind, TmpfsOptions, VolumeOptions, parse_volume};

use super::{Cx, Obj, item};

pub(super) fn ports(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Vec<Port>, Error> {
    let mut out = Vec::new();
    for (i, n) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        if n.as_map().is_some() {
            out.push(long_port(cx, n, &at)?);
            continue;
        }
        // A port may be a whole number; a fraction or a boolean may not.
        let text = match n.text() {
            Some(text) if cx.int(n, &at).is_ok() || cx.text(n, &at).is_ok() => text,
            _ => {
                return Err(cx.expected(n, &at, "a port as a string, a whole number or a mapping"));
            }
        };
        out.extend(parse_port(text).map_err(|e| cx.invalid(n, &at, e.to_string()))?);
    }
    Ok(out)
}

fn long_port(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Port, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let target = o.opt("target", |n, p| {
        let port = cx.uint(n, p).ok().and_then(|t| u16::try_from(t).ok());
        port.ok_or_else(|| cx.expected(n, p, "a container port from 0 to 65535"))
    })?;
    let published = o.opt("published", |n, p| {
        let text = cx.option_value(n, p)?;
        let probe = format!("{text}:1");
        match parse_port(&probe) {
            Ok(_) => Ok(text),
            Err(_) => Err(cx.expected(n, p, "a host port or a range like 8000-8010")),
        }
    })?;
    let port = Port {
        host_ip: o.text(cx, "host_ip")?,
        published: published.filter(|p| !p.is_empty()),
        target: 0,
        protocol: o.text(cx, "protocol")?.unwrap_or_else(|| "tcp".to_owned()),
        mode: o.text(cx, "mode")?.unwrap_or_else(|| "ingress".to_owned()),
        name: o.text(cx, "name")?,
        app_protocol: o.text(cx, "app_protocol")?,
    };
    o.finish(cx, None);
    let target = target.ok_or_else(|| cx.invalid(node, path, "a port mapping needs a `target`"))?;
    Ok(Port { target, ..port })
}

pub(super) fn volumes(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Vec<Mount>, Error> {
    let mut out = Vec::new();
    for (i, n) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        if n.as_map().is_some() {
            out.push(long_volume(cx, n, &at)?);
            continue;
        }
        let text = cx
            .text(n, &at)
            .map_err(|_| cx.expected(n, &at, "a mount as a string or a mapping"))?;
        let short = parse_volume(&text).map_err(|e| cx.invalid(n, &at, e.to_string()))?;
        for option in short.ignored {
            cx.warn(n, &at, WarningKind::IgnoredOption(option));
        }
        out.push(short.mount);
    }
    Ok(out)
}

fn long_volume(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Mount, Error> {
    let mut o = Obj::new(cx, node, path)?;
    let kind = o.opt("type", |n, p| match n.text() {
        Some("bind") => Ok(MountKind::Bind),
        Some("volume") => Ok(MountKind::Volume),
        Some("tmpfs") => Ok(MountKind::Tmpfs),
        Some("npipe") => Ok(MountKind::Npipe),
        Some("cluster") => Ok(MountKind::Cluster),
        Some("image") => Ok(MountKind::Image),
        _ => Err(cx.expected(n, p, "bind, volume, tmpfs, npipe, cluster or image")),
    })?;
    let mut mount = Mount {
        kind: kind.ok_or_else(|| cx.invalid(node, path, "a mount mapping needs a `type`"))?,
        source: o.text(cx, "source")?.filter(|s| !s.is_empty()),
        target: o
            .text(cx, "target")?
            .map(|t| crate::paths::clean(&t))
            .unwrap_or_default(),
        read_only: o.boolean(cx, "read_only")?.unwrap_or(false),
        consistency: o.text(cx, "consistency")?,
        bind: None,
        volume: None,
        tmpfs: None,
        image_subpath: None,
    };
    if let Some((n, p)) = o.get("bind") {
        let mut b = Obj::new(cx, n, &p)?;
        mount.bind = Some(BindOptions {
            propagation: b.text(cx, "propagation")?,
            create_host_path: b.boolean(cx, "create_host_path")?.unwrap_or(true),
            selinux: b.text(cx, "selinux")?,
            recursive: b.text(cx, "recursive")?,
        });
        b.finish(cx, None);
    }
    if let Some((n, p)) = o.get("volume") {
        let mut v = Obj::new(cx, n, &p)?;
        mount.volume = Some(VolumeOptions {
            nocopy: v.boolean(cx, "nocopy")?.unwrap_or(false),
            subpath: v.text(cx, "subpath")?,
            labels: v.string_map(cx, "labels")?,
        });
        v.finish(cx, None);
    }
    if let Some((n, p)) = o.get("tmpfs") {
        let mut t = Obj::new(cx, n, &p)?;
        mount.tmpfs = Some(TmpfsOptions {
            size: t.bytes(cx, "size")?,
            mode: t.opt("mode", |n, p| tmpfs_mode(cx, n, p))?,
        });
        t.finish(cx, None);
    }
    if let Some((n, p)) = o.get("image") {
        let mut image = Obj::new(cx, n, &p)?;
        mount.image_subpath = image.text(cx, "subpath")?;
        image.finish(cx, None);
    }
    o.finish(cx, None);
    if mount.target.is_empty() {
        return Err(cx.invalid(node, path, "a mount mapping needs a `target`"));
    }
    if mount.kind == MountKind::Bind && mount.source.is_none() {
        return Err(cx.invalid(node, path, "a bind mount needs a `source`"));
    }
    Ok(mount)
}

/// The permission bits of a tmpfs mount. Unlike the mode of a secret or a config, a string is not accepted.
fn tmpfs_mode(cx: &Cx<'_>, node: &Node, path: &str) -> Result<u32, Error> {
    let number = cx
        .uint(node, path)
        .ok()
        .filter(|_| cx.text(node, path).is_err());
    let mode = number.and_then(|m| u32::try_from(m).ok());
    mode.ok_or_else(|| cx.expected(node, path, "permission bits as a number, such as 01777"))
}
