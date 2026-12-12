//! The start of a container's first process: its cgroup and device rules, its generated files and volumes,
//! whose network it is in, and then the launch.

use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::RunPlan;
use doze_runspec::net::Namespace;

use super::launch::device_filter;
use super::{LinuxRuntime, pause};
use crate::cgroupfs;
use crate::ids::Layout;
use crate::plan::Target;
use crate::steps::steps;
use crate::sys;

/// The namespaces of a new container. Its network namespace has only loopback in this version.
const NAMESPACES: u64 = sys::CLONE_NEWNS
    | sys::CLONE_NEWPID
    | sys::CLONE_NEWIPC
    | sys::CLONE_NEWUTS
    | sys::CLONE_NEWNET
    | sys::CLONE_NEWCGROUP;

impl LinuxRuntime {
    /// [`crate::runtime::Runtime::start`]: the container's first process, its pid.
    pub(super) fn start_first(
        &mut self,
        container: &str,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        // What this version cannot do is refused here, by name, before anything is made.
        steps(plan)?;
        crate::linux::trace::begin();
        let cgroup = self.layout.cgroup(container);
        cgroupfs::create(&cgroup, &plan.cgroup.files, &mut pause)?;
        crate::linux::trace::stage("cgroup");
        // The device rules go on before anything is in the cgroup: no process of the container ever runs
        // without them. A plan with no rules (a privileged container) gets no filter.
        if !plan.devices.is_empty() {
            device_filter(&cgroup, &plan.devices).inspect_err(|_| {
                let _ = cgroupfs::remove(&cgroup, &mut pause);
            })?;
        }
        crate::linux::trace::stage("device filter");
        let etc = self.write_etc(container, plan)?;
        crate::linux::trace::stage("etc files");
        let root = self.layout.root(container).display().to_string();
        let agent = self.exe.to_string_lossy().into_owned();
        let mut plan = plan.clone();
        plan.mounts.rootfs_read_only |= self.read_only.contains(container);
        self.volumes_of(container, &plan)?;
        self.archive.started(container, &plan);
        crate::linux::trace::stage("volumes");
        let volumes = self
            .layout
            .volumes()
            .map(|dir| dir.display().to_string())
            .unwrap_or_default();
        // Whose network: its own (made here, as the plan says), the agent's, or another container's.
        let space = plan
            .net
            .as_ref()
            .map(|net| net.namespace.clone())
            .unwrap_or_default();
        let (namespaces, join_net) = match &space {
            Namespace::Private => (NAMESPACES, None),
            Namespace::Host => (NAMESPACES & !sys::CLONE_NEWNET, None),
            Namespace::Container(other) => match self.pids.get(other) {
                Some(pid) => (NAMESPACES & !sys::CLONE_NEWNET, Some(*pid)),
                None => {
                    let _ = cgroupfs::remove(&cgroup, &mut pause);
                    let text = format!("cannot join network of a non running container: {other}");
                    return Err(Fault::new(ErrorCode::Conflict, text).with_exit_code(125));
                }
            },
        };
        if space == Namespace::Host {
            self.net.host_network();
        }
        let etc = etc_in(&self.layout, &space, etc);
        let net = plan.net.clone().filter(|_| space == Namespace::Private);
        let target = Target::Root {
            root,
            etc,
            agent,
            volumes,
        };
        let config = self.host.config(container, target, plan, join_net);
        let pid = self
            .launch(
                namespaces,
                &cgroup,
                &config,
                (container, &stdio.0),
                net.as_ref(),
            )
            .inspect_err(|_| {
                let _ = cgroupfs::remove(&cgroup, &mut pause);
            })?;
        self.first.insert(pid, container.to_owned());
        self.pids.insert(container.to_owned(), pid);
        crate::linux::trace::done("start");
        Ok(pid)
    }
}

/// A container in another's network has that container's `/etc/hosts`, `hostname` and `resolv.conf`: the very files,
/// so that what changes for the one changes for the other.
fn etc_in(layout: &Layout, space: &Namespace, own: String) -> String {
    match space {
        Namespace::Container(other) => layout.container(other).join("etc").display().to_string(),
        _ => own,
    }
}
