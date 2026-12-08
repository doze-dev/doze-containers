//! The host's directories in the VM: mounting a virtio-fs device once for its shares, telling the child where
//! a bind mount's host source is, and raising file events for changes made on the host
//! (`hostevents`).
//!
//! Each device is mounted at `<state>/shares/<tag>`, `nosuid` and `nodev`: a file of the Mac is never a
//! device node or a way to become root here. A container never sees these mounts, only the bind made from
//! one path beneath one of them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use doze_containers_proto::guest::{Answer, ShareSpec};
use doze_containers_proto::{ErrorCode, Fault};
use rustix::mount::{MountFlags, mount};

use crate::binds::{HostBind, HostBinds, share_root};
use crate::ids::Layout;
use crate::linux::host;
use crate::linux::hostevents::Events;
use crate::linux::hostports::Ports;
use crate::linux::hostsock::Sockets;
use crate::plan::{ChildConfig, Target};
use crate::runtime::HostCall;
use doze_runspec::RunPlan;

/// What the runtime holds about the host's files.
pub(crate) struct Host {
    /// Where the devices are mounted: `<state>/shares`.
    dir: PathBuf,
    mounted: BTreeSet<String>,
    /// The host binds of each container's next start.
    pending: BTreeMap<String, HostBinds>,
    /// The listening sockets that stand for the engine's.
    pub(crate) sockets: Sockets,
    /// The TCP ports in containers that lead to the engine.
    pub(crate) ports: Ports,
    /// The kernel's device for file events.
    events: Events,
}

impl Host {
    pub(crate) fn new(layout: &Layout) -> Self {
        Self {
            dir: layout.state.join("shares"),
            mounted: BTreeSet::new(),
            pending: BTreeMap::new(),
            sockets: Sockets::new(layout),
            ports: Ports::default(),
            events: Events::default(),
        }
    }

    /// One request about the host's files.
    pub(crate) fn call(&mut self, call: HostCall<'_>) -> Result<Answer, Fault> {
        match call {
            HostCall::ShareAdd(spec) => self.add(spec)?,
            // The device stays mounted: another share may be on it, and a mount with nothing in use costs
            // nothing.
            HostCall::ShareRemove(_) => {}
            HostCall::Binds { container, binds } => {
                self.pending.insert(container.to_owned(), binds.clone());
            }
            HostCall::Sockets(paths) => self.sockets.listen_for(paths)?,
            HostCall::Ports {
                container,
                pid,
                ports,
            } => self.ports.set(&self.sockets, container, pid, ports)?,
            HostCall::Touch(paths) => {
                return Ok(Answer::Raised(self.events.raise(&self.dir, paths)));
            }
        }
        Ok(Answer::Done {})
    }

    fn add(&mut self, spec: &ShareSpec) -> Result<(), Fault> {
        let at = self.dir.join(&spec.tag);
        if !self.mounted.contains(&spec.tag) {
            let what = format!("mounting the shared directory device {}", spec.tag);
            std::fs::create_dir_all(&at).map_err(|e| host(&what, e))?;
            let flags = MountFlags::NOSUID | MountFlags::NODEV;
            mount(spec.tag.as_str(), &at, "virtiofs", flags, None).map_err(|e| host(&what, e))?;
            read_ahead(&at);
            self.mounted.insert(spec.tag.clone());
        }
        let root = self.dir.join(share_root(spec));
        if appeared(&at, spec.name.as_deref()) && root.is_dir() {
            return Ok(());
        }
        let text = format!(
            "the host shares no directory {} for {}",
            share_root(spec),
            spec.host_path
        );
        Err(Fault::new(ErrorCode::NotFound, text))
    }

    /// What the child of a container's start is handed: the plan and where it goes, with the host binds told
    /// for this start as the child needs them (a share's directory as a path of the agent's view, the
    /// engine's socket as the agent's listening socket). A socket nothing listens for keeps its host path,
    /// which the child will not find, and says so.
    pub(crate) fn config(
        &mut self,
        container: &str,
        target: Target,
        plan: RunPlan,
        join_net: Option<u32>,
    ) -> ChildConfig {
        let mut host = self.pending.remove(container).unwrap_or_default();
        for bind in host.binds.values_mut() {
            match bind {
                HostBind::Shared { root, .. } => {
                    *root = self.dir.join(root.as_str()).display().to_string();
                }
                HostBind::Socket { path } => {
                    if let Some(listening) = self.sockets.path_of(path) {
                        *path = listening;
                    }
                }
            }
        }
        ChildConfig {
            target,
            plan,
            join_net,
            host,
        }
    }
}

/// How long a directory added to a running VM's device may take to show in the guest.
const APPEARS_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Waits for a name to show in a device that shows several directories. The host replaces the device's
/// share while the VM runs, and the guest is not told when that has taken effect; so the device's top
/// directory is read (which asks the host each time, and leaves no memory of a name that was not there)
/// until the name is in it.
fn appeared(device: &std::path::Path, name: Option<&str>) -> bool {
    let Some(name) = name else {
        return true;
    };
    let start = std::time::Instant::now();
    loop {
        let listed = std::fs::read_dir(device);
        if listed.is_ok_and(|mut all| all.any(|e| e.is_ok_and(|e| e.file_name() == name))) {
            let waited = start.elapsed();
            if waited.as_millis() > 0 {
                crate::linux::log(&format!("the share {name} appeared after {waited:?}"));
            }
            return true;
        }
        if start.elapsed() > APPEARS_WITHIN {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// How far ahead the kernel reads a file of a share that is being read in order, in kB. The default of 128
/// gave about 1 GB/s reading 1 GiB through a share; 4096 gave about 2.4 GB/s (notes/HISTORY.md, "Bind mounts from
/// the host").
const READ_AHEAD_KB: &str = "4096";

/// Sets the read-ahead of the file system mounted at `at`; a kernel that will not take it reads as before.
fn read_ahead(at: &std::path::Path) {
    let Ok(found) = rustix::fs::stat(at) else {
        return;
    };
    let device = found.st_dev;
    let settings = format!(
        "/sys/class/bdi/{}:{}/read_ahead_kb",
        rustix::fs::major(device),
        rustix::fs::minor(device)
    );
    let _ = std::fs::write(settings, READ_AHEAD_KB);
}
