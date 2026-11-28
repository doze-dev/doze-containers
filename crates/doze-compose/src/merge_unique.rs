//! Which entries of a merged list stand for the same thing, so the later one replaces the earlier one in place.

use crate::node::{Node, Val};
use crate::volumes::parse_volume;

/// How entries of the list at a path are told apart.
enum Index {
    /// Never the same.
    None,
    /// `KEY=value` or a bare word: by the key.
    Key,
    /// By the whole text.
    Text,
    /// A mount: by its target.
    Volume,
    /// A secret or config reference: by where it lands, with this directory for the short form.
    FileMount(&'static str),
    /// A port: the short form by its text, the long form by address, ports and protocol.
    Port,
    /// A device: by its path in the container.
    Device,
    /// An `env_file` entry: by its path.
    EnvFile,
}

fn index_for(path: &[&str]) -> Index {
    match path {
        ["services", _, key] => match *key {
            "environment" | "labels" | "annotations" | "cap_add" | "cap_drop" | "dns"
            | "dns_opt" | "dns_search" | "profiles" | "sysctls" | "tmpfs" | "links" => Index::Key,
            "configs" => Index::FileMount(""),
            "secrets" => Index::FileMount("/run/secrets"),
            "env_file" => Index::EnvFile,
            "expose" => Index::Text,
            "ports" => Index::Port,
            "volumes" => Index::Volume,
            "devices" => Index::Device,
            _ => Index::None,
        },
        ["services", _, "build", "tags"] => Index::Key,
        ["services", _, "networks", _, "aliases" | "link_local_ips"] => Index::Key,
        _ => Index::None,
    }
}

/// Keeps one entry per identity: a later entry takes the place of the earlier one it matches.
pub(crate) fn unique(entries: Vec<Node>, path: &[&str]) -> Vec<Node> {
    let index = index_for(path);
    if matches!(index, Index::None) {
        return entries;
    }
    let mut out: Vec<(Option<String>, Node)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = identity(&index, &entry);
        let slot = id
            .as_ref()
            .and_then(|id| out.iter_mut().find(|(have, _)| have.as_ref() == Some(id)));
        match slot {
            Some((_, node)) => *node = entry,
            None => out.push((id, entry)),
        }
    }
    out.into_iter().map(|(_, node)| node).collect()
}

fn identity(index: &Index, entry: &Node) -> Option<String> {
    let text = entry.text();
    let field = |key: &str| entry.get(key).and_then(Node::text).map(str::to_owned);
    match index {
        Index::None => None,
        Index::Key => text.map(|t| t.split_once('=').map_or(t, |(k, _)| k).to_owned()),
        Index::Text => text.map(str::to_owned),
        Index::Volume => match &entry.val {
            Val::Map(_) => field("target").map(|t| crate::paths::clean(&t)),
            _ => parse_volume(text?).ok().map(|short| short.mount.target),
        },
        Index::FileMount(dir) => match &entry.val {
            Val::Map(_) => field("target").or_else(|| Some(format!("{dir}/{}", field("source")?))),
            _ => Some(format!("{dir}/{}", text?)),
        },
        Index::Port => match &entry.val {
            Val::Map(_) => Some(format!(
                "{}:{}:{}/{}",
                field("host_ip").unwrap_or_else(|| "0.0.0.0".to_owned()),
                field("published").unwrap_or_default(),
                field("target")?,
                field("protocol").unwrap_or_else(|| "tcp".to_owned()),
            )),
            _ => text.map(str::to_owned),
        },
        Index::Device => match &entry.val {
            Val::Map(_) => field("target"),
            _ => {
                let mut parts = text?.split(':');
                let first = parts.next()?;
                Some(parts.next().unwrap_or(first).to_owned())
            }
        },
        Index::EnvFile => match &entry.val {
            Val::Map(_) => field("path"),
            _ => text.map(str::to_owned),
        },
    }
}
