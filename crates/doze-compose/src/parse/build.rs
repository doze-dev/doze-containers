//! The `build` section: a context as a string, or the long form.

use crate::error::Error;
use crate::model::{Build, BuildSecret};
use crate::node::{Node, Val};

use super::{Cx, Obj, Sized, child, item};

/// Build keys of the specification that are kept as written, without a typed field.
const KEPT: &[&str] = &[
    "entitlements",
    "isolation",
    "privileged",
    "provenance",
    "sbom",
    "ulimits",
];

pub(super) fn build(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Build, Error> {
    if node.as_map().is_none() {
        let context = cx
            .text(node, path)
            .map_err(|_| cx.expected(node, path, "a build context as a string, or a mapping"))?;
        return Ok(Build {
            context,
            dockerfile: Some("Dockerfile".to_owned()),
            ..Build::default()
        });
    }
    let mut o = Obj::new(cx, node, path)?;
    let mut b = Build {
        context: o.text(cx, "context")?.unwrap_or_else(|| ".".to_owned()),
        dockerfile: o.text(cx, "dockerfile")?,
        dockerfile_inline: o.text(cx, "dockerfile_inline")?,
        args: o.key_values(cx, "args")?,
        target: o.text(cx, "target")?,
        cache_from: o.strings(cx, "cache_from")?,
        cache_to: o.strings(cx, "cache_to")?,
        platforms: o.strings(cx, "platforms")?,
        labels: o.string_map(cx, "labels")?,
        network: o.text(cx, "network")?,
        shm_size: o.bytes(cx, "shm_size", Sized::Whole)?,
        additional_contexts: o.string_map(cx, "additional_contexts")?,
        tags: o.strings(cx, "tags")?,
        pull: o.boolean(cx, "pull")?,
        no_cache: o.boolean(cx, "no_cache")?,
        ..Build::default()
    };
    if b.dockerfile.is_none() && b.dockerfile_inline.is_none() {
        b.dockerfile = Some("Dockerfile".to_owned());
    }
    b.secrets = o
        .opt("secrets", |n, p| secrets(cx, n, p))?
        .unwrap_or_default();
    b.ssh = o.opt("ssh", |n, p| ssh(cx, n, p))?.unwrap_or_default();
    b.extra_hosts = o
        .opt("extra_hosts", |n, p| hosts(cx, n, p))?
        .unwrap_or_default();
    o.keep(KEPT, &mut b.other);
    o.finish(cx, Some(&mut b.extensions));
    Ok(b)
}

fn secrets(cx: &mut Cx<'_>, node: &Node, path: &str) -> Result<Vec<BuildSecret>, Error> {
    let mut out = Vec::new();
    for (i, n) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        if n.as_map().is_none() {
            out.push(BuildSecret {
                source: cx.text(n, &at)?,
                ..BuildSecret::default()
            });
            continue;
        }
        let mut o = Obj::new(cx, n, &at)?;
        let source = o.text(cx, "source")?;
        let secret = BuildSecret {
            source: String::new(),
            target: o.text(cx, "target")?,
            uid: o.text(cx, "uid")?,
            gid: o.text(cx, "gid")?,
            mode: o.mode(cx, "mode")?,
        };
        o.finish(cx, None);
        let source = source.ok_or_else(|| cx.invalid(n, &at, "a `source` is needed"))?;
        out.push(BuildSecret { source, ..secret });
    }
    Ok(out)
}

/// `default`, `id=path` in a list, or a mapping of id to path. Kept as `id` or `id=path`.
fn ssh(cx: &Cx<'_>, node: &Node, path: &str) -> Result<Vec<String>, Error> {
    let pairs = cx.key_values(node, path)?;
    Ok(pairs
        .into_iter()
        .map(|(id, key)| key.map_or(id.clone(), |k| format!("{id}={k}")))
        .collect())
}

/// Build-time hosts, as `host=address`, from a list or a mapping.
fn hosts(cx: &Cx<'_>, node: &Node, path: &str) -> Result<Vec<String>, Error> {
    let Val::Map(entries) = &node.val else {
        return cx.strings(node, path);
    };
    let mut out = Vec::new();
    for (host, n) in entries {
        for address in cx.string_or_strings(n, &child(path, host))? {
            out.push(format!("{host}={address}"));
        }
    }
    Ok(out)
}
