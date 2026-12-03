//! Bind mounts from the Mac (`-v /Users/me/app:/app`): the directory is shared with the VM when a container needs
//! it, through the helper's one bind device, and the agent binds from it (`crates/doze-guest/notes/HISTORY.md`, "Bind mounts
//! from the host").
//!
//! What a container can reach of the Mac is what it was given; what the VM can reach is the union of what its
//! containers were given. A share is the directory bound (a file's directory for a file), or one already shared
//! that holds it; it is taken away when no container that may run again binds from it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doze_containers_proto::guest::{Op, ShareSpec};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::{Engine, fault};
use crate::agent::Agent;

/// The device the helper shows bound directories through.
pub(crate) const TAG: &str = "doze-binds";

/// The directories shared through the bind device: the host directory, its name in the device.
pub(crate) type Shares = BTreeMap<String, String>;

/// Resolves each bind source as the Mac sees it (`/tmp` is `/private/tmp`, links followed), and makes a missing one
/// as Docker does: a `-v` source becomes a directory; a `--mount` source (named in `must_exist`) is refused.
///
/// # Errors
/// Docker's words for a `--mount` source that is not there, or a source that cannot be made.
pub(crate) fn resolve(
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
                return Err(fault(
                    ErrorCode::Invalid,
                    format!(
                        "invalid mount config for type \"bind\": bind source path does not exist: {source}"
                    ),
                ));
            }
            std::fs::create_dir_all(path).map_err(|e| {
                fault(
                    ErrorCode::Invalid,
                    format!("error while creating mount source path '{source}': {e}"),
                )
            })?;
        }
        let real = std::fs::canonicalize(path)
            .map_err(|e| fault(ErrorCode::Invalid, format!("{source}: {e}")))?;
        *source = real.display().to_string();
    }
    Ok(())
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
    /// Before a start: every directory the container binds from is shared, the helper's device shows it and the
    /// agent knows it.
    pub(crate) fn share_binds(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        request: &ContainerRequest,
    ) -> Result<(), Fault> {
        // On a Linux host a bind's source is the agent's own path: nothing to share, nothing to watch.
        if self.config.hosted {
            return Ok(());
        }
        let sources: Vec<String> = request
            .mounts
            .iter()
            .filter_map(|m| match m {
                Mount::Bind { source, .. } if !is_engine_socket(source) => Some(source.clone()),
                _ => None,
            })
            .collect();
        for source in sources {
            let held = self
                .lock()
                .shares
                .keys()
                .any(|dir| Path::new(&source).starts_with(dir));
            if held {
                continue;
            }
            let dir = share_dir(&source);
            let name = name_of(&dir);
            let dirs = {
                let mut inner = self.lock();
                inner.shares.insert(dir.display().to_string(), name.clone());
                inner
                    .shares
                    .iter()
                    .map(|(d, n)| (n.clone(), d.clone()))
                    .collect::<BTreeMap<_, _>>()
            };
            self.vmm.set_binds(&dirs)?;
            let spec = ShareSpec {
                host_path: dir.display().to_string(),
                tag: TAG.to_owned(),
                name: Some(name),
                read_only: false,
            };
            match agent.call(Op::ShareAdd(spec)) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
        }
        // Also when every source was shared already (by a daemon before this one, which the agent remembers).
        self.rewatch();
        Ok(())
    }

    /// After a container is removed: shares that no remaining container binds from are taken away.
    pub(crate) fn unshare_unused(self: &Arc<Self>) {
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
                let _ = agent.call(Op::ShareRemove {
                    host_path: dir.clone(),
                });
            }
        }
        let dirs = {
            let mut inner = self.lock();
            for dir in &unused {
                inner.shares.remove(dir);
            }
            inner
                .shares
                .iter()
                .map(|(d, n)| (n.clone(), d.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        if agent.is_some() {
            let _ = self.vmm.set_binds(&dirs);
        }
        self.rewatch();
    }
}
