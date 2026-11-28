//! One entry per identity in a service's lists, as Compose enforces on every file it loads: a later entry
//! takes the place of the earlier one that stands for the same thing.

use crate::model::Service;

/// Keeps one entry per key; a later entry replaces the earlier one in its place.
fn unique_by<T>(items: &mut Vec<T>, key: impl Fn(&T) -> String) {
    let mut out: Vec<(String, T)> = Vec::with_capacity(items.len());
    for entry in items.drain(..) {
        let id = key(&entry);
        match out.iter_mut().find(|(have, _)| *have == id) {
            Some((_, slot)) => *slot = entry,
            None => out.push((id, entry)),
        }
    }
    items.extend(out.into_iter().map(|(_, entry)| entry));
}

/// A `KEY=value` entry by its key; anything else by itself.
#[allow(clippy::ptr_arg)]
fn key_of(text: &String) -> String {
    text.split_once('=')
        .map_or(text.as_str(), |(key, _)| key)
        .to_owned()
}

pub(super) fn service(s: &mut Service) {
    let lists = [
        &mut s.cap_add,
        &mut s.cap_drop,
        &mut s.dns,
        &mut s.dns_opt,
        &mut s.dns_search,
        &mut s.profiles,
        &mut s.tmpfs,
        &mut s.links,
    ];
    for list in lists {
        unique_by(list, key_of);
    }
    unique_by(&mut s.expose, String::clone);
    unique_by(&mut s.ports, |p| {
        let ip = p.host_ip.as_deref().unwrap_or("0.0.0.0");
        format!("{ip}:{:?}:{}/{}", p.published, p.target, p.protocol)
    });
    unique_by(&mut s.volumes, |m| m.target.clone());
    unique_by(&mut s.devices, |d| d.target.clone());
    unique_by(&mut s.env_file, |e| e.path.clone());
    unique_by(&mut s.secrets, |r| {
        r.target
            .clone()
            .unwrap_or_else(|| format!("/run/secrets/{}", r.source))
    });
    unique_by(&mut s.configs, |r| {
        r.target.clone().unwrap_or_else(|| format!("/{}", r.source))
    });
    if let Some(build) = &mut s.build {
        unique_by(&mut build.tags, key_of);
    }
    for network in s.networks.values_mut() {
        unique_by(&mut network.aliases, key_of);
        unique_by(&mut network.link_local_ips, key_of);
    }
}
