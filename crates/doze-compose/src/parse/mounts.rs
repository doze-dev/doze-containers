//! `ports` and `volumes`: the short syntaxes through their parsers, and the long forms.

use crate::error::{Error, WarningKind};
use crate::node::{Kind, Node};
use crate::ports::{Port, parse_port, port_range};
use crate::units::ByteSize;
use crate::volumes::{BindOptions, Mount, MountKind, TmpfsOptions, VolumeOptions, parse_volume};

use super::{Cx, Obj, Sized, item};

pub(super) fn ports(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Vec<Port>, Error> {
    // Each port with the identity Compose gives it; a later port with the same identity takes its place.
    let mut out: Vec<(String, Port)> = Vec::new();
    let mut add = |key: String, port: Port| match out.iter_mut().find(|(have, _)| *have == key) {
        Some((_, slot)) => *slot = port,
        None => out.push((key, port)),
    };
    for (i, n) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        if n.as_map().is_some() {
            let (key, port) = long_port(cx, n, &at)?;
            add(key, port);
            continue;
        }
        // A port may be a whole number; a fraction, a boolean or a date may not.
        let text = match n.text() {
            Some(text) if cx.int(n, &at).is_ok() || cx.text(n, &at).is_ok() => text,
            _ => {
                return Err(cx.expected(n, &at, "a port as a string, a whole number or a mapping"));
            }
        };
        for port in parse_port(text).map_err(|e| cx.invalid(n, &at, e.to_string()))? {
            add(
                identity(&port, port.published.as_deref().unwrap_or("<none>")),
                port,
            );
        }
    }
    Ok(out.into_iter().map(|(_, port)| port).collect())
}

/// What makes two ports the same port: address, published port, target and protocol.
fn identity(port: &Port, published: &str) -> String {
    let ip = port.host_ip.as_deref().unwrap_or("0.0.0.0");
    format!("{ip}:{published}:{}/{}", port.target, port.protocol)
}

fn long_port(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<(String, Port), Error> {
    let mut o = Obj::new(cx, node, path)?;
    let target = o.opt("target", |n, p| {
        // A whole number, also when written as a string or with a decimal point.
        let whole = n
            .text()
            .and_then(|t| t.parse::<f64>().ok())
            .filter(|f| f.fract() == 0.0);
        let port = whole
            .filter(|_| cx.float(n, p).is_ok())
            .filter(|f| (0.0..=65535.0).contains(f));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let port = port.map(|f| f as u16);
        let kinds = [Kind::Int, Kind::Float, Kind::Str];
        port.ok_or_else(|| cx.unreadable(n, p, &kinds, "a container port from 0 to 65535"))
    })?;
    // Compose takes any text as the published port; a number is kept apart from the same digits as text
    // when it compares ports, which is why `published: 80` and "80:80" stay two ports there and here.
    let mut numeric = false;
    let published = o.opt("published", |n, p| {
        numeric = cx.int(n, p).is_ok() && cx.text(n, p).is_err();
        match cx.text(n, p) {
            Ok(text) => Ok(text),
            Err(_) if numeric => cx.option_value(n, p),
            Err(_) => Err(cx.expected(n, p, "a host port as a whole number or a string")),
        }
    })?;
    let published = published.filter(|p| !p.is_empty());
    let port = Port {
        host_ip: o.text(cx, "host_ip")?,
        published_range: published.as_deref().and_then(port_range),
        published,
        target: 0,
        protocol: o.text(cx, "protocol")?.unwrap_or_else(|| "tcp".to_owned()),
        mode: o.text(cx, "mode")?.unwrap_or_else(|| "ingress".to_owned()),
        name: o.text(cx, "name")?,
        app_protocol: o.text(cx, "app_protocol")?,
    };
    o.finish(cx, None);
    let target = target.ok_or_else(|| cx.invalid(node, path, "a port mapping needs a `target`"))?;
    let port = Port { target, ..port };
    let published = match &port.published {
        Some(text) if numeric => format!("<number {text}>"),
        Some(text) => text.clone(),
        None => "<none>".to_owned(),
    };
    Ok((identity(&port, &published), port))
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
        _ => Err(cx.unreadable(
            n,
            p,
            &[Kind::Str],
            "bind, volume, tmpfs, npipe, cluster or image",
        )),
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
            size: tmpfs_size(cx, &mut t)?,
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

/// The size of a tmpfs mount: a whole number that is not negative, or a string.
fn tmpfs_size(cx: &mut Cx<'_>, tmpfs: &mut Obj<'_>) -> Result<Option<ByteSize>, Error> {
    let size = tmpfs.bytes(cx, "size", Sized::Whole)?;
    if let Some((node, path)) = tmpfs.get("size")
        && cx.int(node, &path).is_ok_and(|n| n < 0)
        && cx.text(node, &path).is_err()
    {
        return Err(cx.invalid(node, &path, "a tmpfs size cannot be negative"));
    }
    Ok(size)
}
