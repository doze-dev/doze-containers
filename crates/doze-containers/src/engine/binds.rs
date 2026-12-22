//! Bind mounts from the Mac (`-v /Users/me/app:/app`): the directory is shared with the VM when a container needs
//! it, through the helper's one bind device, and the agent binds from it (`crates/doze-guest/notes/HISTORY.md`, "Bind mounts
//! from the host").
//!
//! What a container can reach of the Mac is what it was given; what the VM can reach is the union of what its
//! containers were given. A share is the directory bound (a file's directory for a file), or one already shared
//! that holds it; it is taken away when no container that may run again binds from it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use doze_containers_proto::guest::{Op, ShareSpec};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::{Engine, fault};
use crate::agent::Agent;
use crate::config::Config;

mod rule;
mod slow;

pub(crate) use rule::asked_for;

/// The device the helper shows bound directories through.
pub(crate) const TAG: &str = "doze-binds";

/// How long the agent has to answer a share request. One change of the set is made at a time
/// ([`Engine::binds_sync`]), so an agent that has stopped answering would hold every later start with a bind
/// and every removal behind the first: the change gives up, takes back what it did, and lets the next one in.
const AGENT_PATIENCE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(20)
};

/// The directories shared through the bind device: the host directory, its name in the device.
pub(crate) type Shares = BTreeMap<String, String>;

/// Resolves each bind source as the Mac sees it (`/tmp` is `/private/tmp`, links followed), and makes a missing one
/// as Docker does: a `-v` source becomes a directory; a `--mount` source (named in `must_exist`) is refused.
///
/// A source is then held to the rule of what may be bound ([`rule`]), as the host resolves it. The rule comes
/// before anything is made: a refused `-v` leaves no folder behind.
///
/// # Errors
/// Docker's words for a `--mount` source that is not there, or a source that cannot be made; the rule's words
/// for a path that may not be bound.
pub(crate) fn resolve(
    config: &Config,
    request: &mut ContainerRequest,
    must_exist: &BTreeSet<String>,
) -> Result<(), Fault> {
    for mount in &mut request.mounts {
        let Mount::Bind { source, .. } = mount else {
            continue;
        };
        if is_engine_socket(source) {
            continue;
        }
        let path = Path::new(source.as_str());
        if !path.exists() {
            if must_exist.contains(source.as_str()) {
                return Err(gone(source));
            }
            rule::check(config, source, &resolved_ahead(path))?;
            std::fs::create_dir_all(path).map_err(|e| {
                fault(
                    ErrorCode::Invalid,
                    format!("error while creating mount source path '{source}': {e}"),
                )
            })?;
        }
        let real = std::fs::canonicalize(path)
            .map_err(|e| fault(ErrorCode::Invalid, format!("{source}: {e}")))?;
        rule::check(config, source, &real)?;
        *source = real.display().to_string();
    }
    Ok(())
}

/// Where a path that is not there yet will be, as the host resolves it: its nearest folder that exists,
/// resolved, and the rest of the path after it.
fn resolved_ahead(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(at) {
            return rest.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                at = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// Docker's words for a bind source that is not there.
fn gone(source: &str) -> Fault {
    fault(
        ErrorCode::Invalid,
        format!(
            "invalid mount config for type \"bind\": bind source path does not exist: {source}"
        ),
    )
}

/// A source that now leads somewhere else than when the container was made.
fn moved(source: &str, real: &Path) -> Fault {
    fault(
        ErrorCode::Invalid,
        format!(
            "invalid mount config for type \"bind\": {source} is now a link to {}; make the container again to bind what it leads to",
            real.display()
        ),
    )
}

/// What the helper's device is told to show: each share's name in the device, and its directory.
fn device_set(shares: &Shares) -> BTreeMap<String, String> {
    shares.iter().map(|(d, n)| (n.clone(), d.clone())).collect()
}

/// Docker's socket and the engine's own: bound as a socket of the agent's, not through a share.
fn is_engine_socket(source: &str) -> bool {
    source == "/var/run/docker.sock"
        || source.ends_with("/docker.sock")
        || source.ends_with("/engine.sock")
}

/// The directory to share for a source: its own if it is one, its parent's if it is a file.
fn share_dir(source: &str) -> PathBuf {
    let path = Path::new(source);
    if path.is_dir() {
        path.to_owned()
    } else {
        path.parent().unwrap_or(path).to_owned()
    }
}

/// The name a directory has in the bind device: stable, short, and not the path.
fn name_of(dir: &Path) -> String {
    doze_oci::Digest::of(dir.display().to_string().as_bytes())
        .hex()
        .get(..16)
        .unwrap_or_default()
        .to_owned()
}

impl<F: Fs> Engine<F> {
    /// What a Docker client is told at create of the request's binds: on a Mac, each bound folder with a great
    /// many files, with the measured cost and the volume that avoids it. Nothing on a Linux host, where a bind
    /// is the host's own file system.
    #[must_use]
    pub fn bind_warnings(&self, request: &ContainerRequest) -> Vec<String> {
        if self.config.hosted {
            return Vec::new();
        }
        slow::warnings(request)
    }

    /// Before a start: every directory the container binds from is shared, the helper's device shows it and the
    /// agent knows it. The device is changed once for all of them: the helper's `binds` op replaces its whole
    /// set, so the set sent is always every share there is.
    pub(crate) fn share_binds(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        request: &ContainerRequest,
    ) -> Result<(), Fault> {
        // On a Linux host a bind's source is the agent's own path: nothing to share, nothing to watch. A source
        // that is gone is still said here, in the same words as on a Mac, and not made again.
        if self.config.hosted {
            let missing = request.mounts.iter().find_map(|mount| match mount {
                Mount::Bind { source, .. }
                    if !is_engine_socket(source) && !Path::new(source).exists() =>
                {
                    Some(gone(source))
                }
                _ => None,
            });
            return missing.map_or(Ok(()), Err);
        }
        // One change of the set at a time, from reading it to the device showing it (`Engine::binds_sync`).
        let _one = self
            .binds_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut new: Vec<(String, String)> = Vec::new();
        for mount in &request.mounts {
            let Mount::Bind { source, .. } = mount else {
                continue;
            };
            if is_engine_socket(source) {
                continue;
            }
            // Gone since the container was made (deleted while it, or the VM, was down): said here, by name.
            // Nothing is made in its place and its parent is not shared for it.
            if !Path::new(source).exists() {
                return Err(gone(source));
            }
            // What the name leads to may have changed since create (a folder replaced by a link): the rule is
            // for what is shared now.
            let real = std::fs::canonicalize(source).map_err(|_| gone(source))?;
            if real != Path::new(source) {
                rule::check(&self.config, source, &real)?;
                return Err(moved(source, &real));
            }
            let held = |dir: &str| Path::new(source).starts_with(dir);
            if self.lock().shares.keys().any(|d| held(d)) || new.iter().any(|(d, _)| held(d)) {
                continue;
            }
            let dir = share_dir(source);
            new.push((dir.display().to_string(), name_of(&dir)));
        }
        if !new.is_empty() {
            let dirs = {
                let mut inner = self.lock();
                inner.shares.extend(new.iter().cloned());
                device_set(&inner.shares)
            };
            if let Err(why) = self.add_shares(agent, &dirs, &new) {
                let dirs = {
                    let mut inner = self.lock();
                    for (dir, _) in &new {
                        inner.shares.remove(dir);
                    }
                    device_set(&inner.shares)
                };
                // The device may show what was just taken back: it is made the engine's set again.
                let _ = self.vmm.set_binds(&dirs);
                return Err(why);
            }
        }
        // Also when every source was shared already (by a daemon before this one, which the agent remembers).
        self.rewatch();
        Ok(())
    }

    fn add_shares(
        &self,
        agent: &Arc<dyn Agent>,
        dirs: &BTreeMap<String, String>,
        new: &[(String, String)],
    ) -> Result<(), Fault> {
        self.vmm.set_binds(dirs)?;
        for (dir, name) in new {
            let spec = ShareSpec {
                host_path: dir.clone(),
                tag: TAG.to_owned(),
                name: Some(name.clone()),
                read_only: false,
            };
            match agent.call_within(Op::ShareAdd(spec), AGENT_PATIENCE) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
        }
        Ok(())
    }

    /// A daemon that takes over a VM another daemon left: the device still shows what that daemon shared, and
    /// the agent knows each share. They are this daemon's from now on; without them its first `binds` op would
    /// take every running container's directory away.
    pub(crate) fn adopt_shares(&self, agent: &Arc<dyn Agent>) {
        let Ok(doze_containers_proto::guest::Answer::Shares(listed)) = agent.call(Op::ShareList)
        else {
            return;
        };
        let mut inner = self.lock();
        for share in listed {
            if let (true, Some(name)) = (share.spec.tag == TAG, share.spec.name) {
                inner.shares.insert(share.spec.host_path, name);
            }
        }
    }

    /// After a container is removed: shares that no remaining container binds from are taken away.
    pub(crate) fn unshare_unused(self: &Arc<Self>) {
        // One change of the set at a time, from reading it to the device showing it (`Engine::binds_sync`).
        let _one = self
            .binds_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (unused, agent) = {
            let inner = self.lock();
            let sources: Vec<String> = inner
                .store
                .containers
                .values()
                .flat_map(|c| c.request.mounts.iter())
                .filter_map(|m| match m {
                    Mount::Bind { source, .. } => Some(source.clone()),
                    _ => None,
                })
                .collect();
            let unused: Vec<String> = inner
                .shares
                .keys()
                .filter(|dir| {
                    !sources
                        .iter()
                        .any(|s| Path::new(s).starts_with(dir.as_str()))
                })
                .cloned()
                .collect();
            (unused, inner.agent.clone())
        };
        if unused.is_empty() {
            return;
        }
        if let Some(agent) = &agent {
            for dir in &unused {
                // An agent that does not answer is not asked for the rest: each would wait as long again.
                let removed = agent.call_within(
                    Op::ShareRemove {
                        host_path: dir.clone(),
                    },
                    AGENT_PATIENCE,
                );
                if removed.is_err_and(|f| f.message.contains("did not answer")) {
                    break;
                }
            }
        }
        let dirs = {
            let mut inner = self.lock();
            for dir in &unused {
                inner.shares.remove(dir);
            }
            device_set(&inner.shares)
        };
        if agent.is_some() {
            let _ = self.vmm.set_binds(&dirs);
        }
        self.rewatch();
    }
}
