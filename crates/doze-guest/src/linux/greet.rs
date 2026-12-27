//! What the agent says first on every control connection: what this kernel can do, or why it cannot serve.

use std::fs;
use std::path::PathBuf;

use doze_containers_proto::guest::{Capabilities, Frame};
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, wire};

use crate::cgroupfs;
use crate::devfilter;
use crate::ids::Layout;
use crate::probe::{self, Evidence};

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Looks at the kernel. The freezer is looked for in a cgroup made for the purpose, since the root has no
/// `cgroup.freeze` file.
fn evidence(layout: &Layout) -> Evidence {
    let uname = rustix::system::uname();
    let probe_dir = layout.cgroups.join("probe");
    let _ = fs::create_dir_all(&probe_dir);
    let freezer = probe_dir.join("cgroup.freeze").exists();
    let controllers = read(&probe_dir.join("cgroup.controllers").display().to_string());
    let _ = fs::remove_dir(&probe_dir);
    let deny_all = devfilter::bytes(&devfilter::program(&[]));
    Evidence {
        kernel: uname.release().to_string_lossy().into_owned(),
        machine: uname.machine().to_string_lossy().into_owned(),
        filesystems: read("/proc/filesystems"),
        controllers,
        meminfo: read("/proc/meminfo"),
        cpus: std::thread::available_parallelism()
            .map_or(1, |n| u32::try_from(n.get()).unwrap_or(1)),
        freezer,
        seccomp: PathBuf::from("/proc/sys/kernel/seccomp").exists(),
        // The honest test of the device controller: hand the kernel a program (one that refuses everything)
        // and see whether its verifier takes it. It is never attached.
        device_filter: crate::sys::bpf_load_device_program(&deny_all).is_ok(),
        userns: PathBuf::from("/proc/self/ns/user").exists(),
        binfmt_misc: PathBuf::from("/proc/sys/fs/binfmt_misc").exists(),
        rosetta: read(&format!(
            "{}/{}",
            crate::translate::BINFMT,
            crate::translate::NAME
        )),
    }
}

/// Makes the state directory and the containers' cgroup, with every controller the kernel has turned on for it.
fn ground(layout: &Layout) -> Result<(), Fault> {
    let made = |path: &PathBuf| {
        fs::create_dir_all(path)
            .map_err(|e| Fault::new(ErrorCode::Host, format!("making {}: {e}", path.display())))
    };
    made(&layout.state.join("c"))?;
    made(&layout.cgroups)?;
    if let Some(parent) = layout.cgroups.parent() {
        let _ = cgroupfs::enable_controllers(parent);
    }
    cgroupfs::enable_controllers(&layout.cgroups).map(drop)
}

/// The agent's first two frames on every control connection: its hello, then `ready` with what the kernel can
/// do, or `not-ready` naming what it cannot. Also gives the refusal, which is then the answer to every request.
pub(crate) fn greeting(
    layout: &Layout,
    block_layers: bool,
    disk: Option<Fault>,
) -> (Vec<Vec<u8>>, Option<Fault>) {
    let grounded = ground(layout);
    let mut capabilities: Capabilities = probe::capabilities(&evidence(layout));
    if layout.data.is_some() {
        capabilities.features.push("data-disk".to_owned());
    }
    capabilities
        .features
        .push(doze_containers_proto::guest::LISTENING_FEATURE.to_owned());
    capabilities
        .features
        .push(doze_containers_proto::guest::LISTENERS_FEATURE.to_owned());
    // A stream session may ask for windows (`doze-session`).
    capabilities.features.push(doze_session::FEATURE.to_owned());
    let kernel = grounded
        .and_then(|()| probe::check(&capabilities, block_layers))
        .err();
    // A data disk that is there and is not one the agent knows is as much a refusal as a missing feature.
    let refused_disk = disk.is_some();
    let refusal = kernel.or(disk);
    let version = env!("CARGO_PKG_VERSION").to_owned();
    let hello = Hello {
        proto: GUEST_PROTO,
        peer: "agent".to_owned(),
        version,
        stream: None,
    };
    let second = match &refusal {
        Some(fault) => {
            let mut missing = probe::missing(&capabilities, block_layers);
            if refused_disk {
                missing.push("data-disk".to_owned());
            }
            Frame::NotReady {
                missing,
                fault: fault.clone(),
            }
        }
        None => Frame::Ready(capabilities),
    };
    let lines = [wire::encode(&hello), wire::encode(&second)]
        .into_iter()
        .flatten()
        .collect();
    (lines, refusal)
}
