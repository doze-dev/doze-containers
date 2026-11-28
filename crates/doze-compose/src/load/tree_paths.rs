//! Making the relative paths of a document absolute, against the directory its files were loaded from.
//!
//! This runs on the document tree, once per directory: on the files a service `extends` from, on each
//! included project, and at the end on the whole. A path that is already absolute is left alone, so the
//! passes do not undo each other.

use crate::node::{Node, Val};
use crate::paths::resolve_path;
use crate::volumes::bind_source;

struct Base<'a> {
    dir: &'a str,
    home: Option<&'a str>,
}

impl Base<'_> {
    /// Rewrites a string node as an absolute path.
    fn path(&self, node: &mut Node) {
        if node.is_null() {
            return;
        }
        if let Val::Scalar(s) = &mut node.val
            && !s.text.is_empty()
        {
            s.text = resolve_path(self.dir, &s.text, self.home);
        }
    }

    /// A build context: a directory, unless it is a URL or a Git remote.
    fn context(&self, node: &mut Node) {
        if node.text().is_some_and(|t| !is_remote(t)) {
            self.path(node);
        }
    }
}

/// Whether a build context names something to fetch and not a directory.
fn is_remote(context: &str) -> bool {
    let prefixes = [
        "https://",
        "http://",
        "git://",
        "ssh://",
        "github.com/",
        "git@",
    ];
    context.contains("://") || prefixes.iter().any(|p| context.starts_with(p))
}

/// Resolves every path-valued field under `root` (a whole document) against `dir`.
pub(super) fn resolve(root: &mut Node, dir: &str, home: Option<&str>) {
    let base = Base { dir, home };
    if let Some(Val::Map(services)) = root.get_mut("services").map(|n| &mut n.val) {
        for (_, service) in services {
            resolve_service(&base, service);
        }
    }
    for section in ["configs", "secrets"] {
        let Some(Val::Map(objects)) = root.get_mut(section).map(|n| &mut n.val) else {
            continue;
        };
        for (_, object) in objects {
            if let Some(file) = object.get_mut("file") {
                base.path(file);
            }
        }
    }
}

fn resolve_service(base: &Base<'_>, service: &mut Node) {
    if let Some(build) = service.get_mut("build") {
        resolve_build(base, build);
    }
    if let Some(env_file) = service.get_mut("env_file") {
        each(env_file, &|entry| match entry.get_mut("path") {
            Some(path) => base.path(path),
            None => base.path(entry),
        });
    }
    if let Some(label_file) = service.get_mut("label_file") {
        each(label_file, &|entry| base.path(entry));
    }
    if let Some(Val::Seq(volumes)) = service.get_mut("volumes").map(|n| &mut n.val) {
        for volume in volumes {
            resolve_volume(base, volume);
        }
    }
    let watch = service.get_mut("develop").and_then(|d| d.get_mut("watch"));
    if let Some(Val::Seq(rules)) = watch.map(|n| &mut n.val) {
        for rule in rules {
            if let Some(path) = rule.get_mut("path") {
                base.path(path);
            }
        }
    }
}

/// Applies `f` to a node, or to each item when it is a list.
fn each(node: &mut Node, f: &dyn Fn(&mut Node)) {
    match &mut node.val {
        Val::Seq(items) => items.iter_mut().for_each(f),
        _ => f(node),
    }
}

fn resolve_build(base: &Base<'_>, build: &mut Node) {
    if build.as_map().is_none() {
        base.context(build);
        return;
    }
    match build.get_mut("context") {
        Some(context) if !context.is_null() => base.context(context),
        _ => {
            let here = Node::string(base.dir, build);
            build.set("context", here);
        }
    }
    let Some(contexts) = build.get_mut("additional_contexts") else {
        return;
    };
    let is_path = |value: &str| !is_remote(value) && !value.starts_with("service:");
    match &mut contexts.val {
        Val::Map(entries) => {
            for (_, value) in entries {
                if value.text().is_some_and(is_path) {
                    base.path(value);
                }
            }
        }
        Val::Seq(items) => {
            for entry in items {
                let Val::Scalar(s) = &mut entry.val else {
                    continue;
                };
                if let Some((name, value)) = s.text.split_once('=')
                    && is_path(value)
                {
                    s.text = format!("{name}={}", resolve_path(base.dir, value, base.home));
                }
            }
        }
        Val::Scalar(_) => {}
    }
}

fn resolve_volume(base: &Base<'_>, volume: &mut Node) {
    if volume.as_map().is_some() {
        if volume.get("type").and_then(Node::text) == Some("bind")
            && let Some(source) = volume.get_mut("source")
        {
            base.path(source);
        }
        return;
    }
    let Val::Scalar(s) = &mut volume.val else {
        return;
    };
    if let Some((source, rest)) = bind_source(&s.text) {
        s.text = format!("{}{rest}", resolve_path(base.dir, source, base.home));
    }
}
