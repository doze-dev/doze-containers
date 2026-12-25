//! The requests about the host's files: which directories the host shares with the VM, which host paths are
//! the engine's own socket, and file changes passed on from the host. The rule a start meets is here too: in
//! the VM, a bind mount's host source is found in a share or is refused by name.

use std::collections::{BTreeMap, BTreeSet};

use doze_containers_proto::guest::{Answer, Op, ShareListing};
use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::{MountSource, RunPlan};

use super::{Agent, DONE, fault};
use crate::binds::{HostBind, HostBinds, Shares, share_root};
use crate::runtime::{HostCall, Runtime};

/// What the agent holds about the host's files.
#[derive(Debug, Default)]
pub(super) struct HostState {
    shares: Shares,
    /// The host paths of the engine's socket.
    sockets: BTreeSet<String>,
    /// The shares each container's latest plan binds from, by the share's host path.
    used: BTreeMap<String, BTreeSet<String>>,
}

/// Whether a request is one of those about the host's files.
pub(super) fn about_host(op: &Op) -> bool {
    matches!(
        op,
        Op::ShareAdd(_)
            | Op::ShareRemove { .. }
            | Op::ShareList
            | Op::EngineSockets { .. }
            | Op::EnginePorts { .. }
            | Op::FileEvents { .. }
    )
}

impl HostState {
    /// A container was released.
    pub(super) fn released(&mut self, container: &str) {
        self.used.remove(container);
    }

    fn users_of(&self, share: &str) -> Vec<String> {
        let using = self.used.iter().filter(|(_, held)| held.contains(share));
        using.map(|(container, _)| container.clone()).collect()
    }
}

impl<R: Runtime> Agent<R> {
    /// The requests about shares, the engine's socket and file events.
    pub(super) fn host_op(&mut self, op: Op) -> Result<Answer, Fault> {
        match op {
            Op::ShareAdd(spec) => {
                // Checked by shape on a copy first: the device is mounted only for a share that can be held.
                let mut tried = self.host.shares.clone();
                if !tried.add(&spec)? {
                    let text = format!("{} is already shared", spec.host_path);
                    return Err(fault(ErrorCode::Unchanged, text));
                }
                self.runtime.host(HostCall::ShareAdd(&spec))?;
                self.host.shares = tried;
                Ok(DONE)
            }
            Op::ShareRemove { host_path } => {
                let Some(spec) = self.host.shares.get(&host_path).cloned() else {
                    let text = format!("{host_path} is not shared");
                    return Err(fault(ErrorCode::NotFound, text));
                };
                // Of those that hold it, the ones that run: a container that has ended has no mount left, and
                // its next start finds its folder anew.
                let mut users = self.host.users_of(&spec.host_path);
                users.retain(|c| self.running(c).is_ok());
                if !users.is_empty() {
                    let text = format!(
                        "remove share {host_path}: it is in use - [{}]",
                        users.join(", ")
                    );
                    return Err(fault(ErrorCode::Conflict, text));
                }
                self.runtime.host(HostCall::ShareRemove(&spec))?;
                self.host.shares.remove(&host_path);
                Ok(DONE)
            }
            Op::ShareList => {
                let listing = |spec: &doze_containers_proto::guest::ShareSpec| ShareListing {
                    spec: spec.clone(),
                    used_by: self.host.users_of(&spec.host_path),
                };
                Ok(Answer::Shares(
                    self.host.shares.iter().map(listing).collect(),
                ))
            }
            Op::EngineSockets { paths } => {
                if let Some(bad) = paths.iter().find(|path| crate::ids::inside(path).is_err()) {
                    let text = format!("{bad:?} is not an absolute path");
                    return Err(fault(ErrorCode::Invalid, text));
                }
                self.runtime.host(HostCall::Sockets(&paths))?;
                self.host.sockets = paths.into_iter().collect();
                Ok(DONE)
            }
            Op::EnginePorts { container, ports } => {
                check_ports(&ports)?;
                let pid = self.running(&container)?.0;
                self.runtime.host(HostCall::Ports {
                    container: &container,
                    pid,
                    ports: &ports,
                })
            }
            Op::FileEvents { paths } => {
                let located: Vec<Option<(String, String)>> = paths
                    .iter()
                    .map(|path| {
                        let found = self.host.shares.locate(path);
                        found.map(|(spec, relative)| (share_root(spec), relative))
                    })
                    .collect();
                self.runtime.host(HostCall::Touch(&located))
            }
            _ => Err(fault(ErrorCode::Internal, "not a request about the host")),
        }
    }

    /// Before a start: where each host source of the plan's bind mounts is. The runtime is told, and the
    /// shares the plan uses are remembered for the container.
    ///
    /// A source that is the engine's socket becomes the agent's socket. Any other is found in a share. One
    /// in no share is refused when the host is on the other side of a VM; on a Linux host it is a path of
    /// the agent's own view and needs nothing.
    pub(super) fn bind_sources(&mut self, container: &str, plan: &RunPlan) -> Result<(), Fault> {
        let mut binds = HostBinds::default();
        let mut used = BTreeSet::new();
        let remote = self.runtime.host_is_remote();
        for mount in &plan.mounts.mounts {
            let MountSource::HostPath(path) = &mount.source else {
                continue;
            };
            let bind = if self.host.sockets.contains(path) {
                HostBind::Socket { path: path.clone() }
            } else if let Some((spec, relative)) = self.host.shares.locate(path) {
                if spec.read_only && !mount.options.iter().any(|option| option == "ro") {
                    let text = format!(
                        "invalid mount config for type \"bind\": {path} is in {}, which the host shares read-only: mount it read-only",
                        spec.host_path
                    );
                    return Err(fault(ErrorCode::Invalid, text).with_exit_code(125));
                }
                used.insert(spec.host_path.clone());
                HostBind::Shared {
                    root: share_root(spec),
                    relative,
                    host: path.clone(),
                }
            } else if remote {
                return Err(self.host.shares.outside(path));
            } else {
                continue;
            };
            binds.binds.insert(mount.destination.clone(), bind);
        }
        self.runtime.host(HostCall::Binds {
            container,
            binds: &binds,
        })?;
        self.host.used.insert(container.to_owned(), used);
        Ok(())
    }
}

/// An `engine-ports` list: each port above 0 and named once, each name a short word (it is what the engine is
/// told a connection is for).
fn check_ports(ports: &[doze_containers_proto::guest::EnginePort]) -> Result<(), Fault> {
    let mut seen = BTreeSet::new();
    for port in ports {
        let named = !port.name.is_empty()
            && port.name.len() <= 64
            && port
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if port.port == 0 || !named || !seen.insert(port.port) {
            let text = format!("engine-ports: port {} named {:?}", port.port, port.name);
            return Err(fault(ErrorCode::Invalid, text));
        }
    }
    Ok(())
}
