//! What process 1 does before it can serve: the mounts a system needs, a root that `pivot_root` accepts, the
//! loopback interface, and the control device.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsFd;

use rustix::mount::{MountFlags, mount, mount_move, mount_remount};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socket_with,
};

use crate::netlink::{ack, link_up};

fn step<T>(what: &str, result: Result<T, impl std::fmt::Display>) -> Result<T, String> {
    result.map_err(|e| format!("{what}: {e}"))
}

fn kernel_mount(fstype: &str, at: &str, flags: MountFlags, data: &str) -> Result<(), String> {
    step(&format!("mkdir {at}"), fs::create_dir_all(at))?;
    let data = std::ffi::CString::new(data).map_err(|e| e.to_string())?;
    step(
        &format!("mount {fstype} at {at}"),
        mount(fstype, at, fstype, flags, Some(data.as_c_str())),
    )
}

/// Where process 1 keeps a copy of its own binary: what every child executes, and what a container that asked
/// for an init gets bound in read-only.
pub(crate) const AGENT: &std::ffi::CStr = c"/doze-guest";

/// Makes the system a container runtime can work in. Called once, by process 1, before anything else.
///
/// The kernel starts process 1 on `rootfs`, the one mount `pivot_root` refuses as an old root (it has no parent).
/// So the agent mounts a tmpfs, moves it over `/` and changes root into it, as `switch_root` does; every
/// container's `pivot_root` then works. The agent copies its binary into the new root first, and makes that root
/// read-only once it is in it: only `/run` (its state) can be written to.
pub(crate) fn system() -> Result<(), String> {
    let quiet = MountFlags::NOSUID | MountFlags::NOEXEC | MountFlags::NODEV;
    kernel_mount(
        "tmpfs",
        "/newroot",
        MountFlags::NOSUID | MountFlags::NODEV,
        "mode=755,size=64m",
    )?;
    kernel_mount("proc", "/newroot/proc", quiet, "")?;
    kernel_mount("sysfs", "/newroot/sys", quiet, "")?;
    kernel_mount("devtmpfs", "/newroot/dev", MountFlags::NOSUID, "mode=755")?;
    kernel_mount(
        "devpts",
        "/newroot/dev/pts",
        MountFlags::NOSUID | MountFlags::NOEXEC,
        "mode=620,ptmxmode=666,gid=5",
    )?;
    kernel_mount("cgroup2", "/newroot/sys/fs/cgroup", quiet, "")?;
    kernel_mount(
        "tmpfs",
        "/newroot/run",
        MountFlags::NOSUID | MountFlags::NODEV,
        "mode=755",
    )?;
    step("mkdir /newroot/data", fs::create_dir_all("/newroot/data"))?;
    layers_share()?;
    step(
        "copying the agent",
        fs::copy("/newroot/proc/self/exe", "/newroot/doze-guest"),
    )?;
    step("chdir /newroot", rustix::process::chdir("/newroot"))?;
    step("move the new root over /", mount_move(".", "/"))?;
    step("chroot", rustix::process::chroot("."))?;
    step("chdir /", rustix::process::chdir("/"))?;
    step(
        "making / read-only",
        mount_remount("/", MountFlags::RDONLY, ""),
    )?;
    standard_streams();
    step("loopback", loopback_up())?;
    Ok(())
}

/// Process 1 may be started with no standard streams at all (an initramfs without `/dev/console`); then the
/// next three files it opened would become them. Point all three at the console instead.
fn standard_streams() {
    let Ok(console) = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/console")
    else {
        return;
    };
    let _ = rustix::stdio::dup2_stdin(console.as_fd());
    let _ = rustix::stdio::dup2_stdout(console.as_fd());
    let _ = rustix::stdio::dup2_stderr(console.as_fd());
}

/// Brings up interface 1 of the current network namespace: its loopback.
pub(crate) fn loopback_up() -> io::Result<()> {
    let socket = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        None,
    )?; // protocol 0 is NETLINK_ROUTE
    send(&socket, &link_up(1), SendFlags::empty())?;
    let mut reply = [0u8; 256];
    let (read, _) = recv(&socket, &mut reply, RecvFlags::empty())?;
    match ack(reply.get(..read).unwrap_or_default()) {
        Some(Ok(())) => Ok(()),
        Some(Err(errno)) => Err(io::Error::from_raw_os_error(errno)),
        None => Err(io::Error::other("the kernel did not acknowledge")),
    }
}

/// The virtio-fs tag of the engine's directory of converted layers.
pub(crate) const LAYERS_TAG: &str = "doze-layers";
/// Where it is mounted, read-only.
pub(crate) const LAYERS_AT: &str = "/layers";

/// Mounts the engine's layer directory, when the VM was given one: a read-only virtio-fs share under
/// [`LAYERS_TAG`]. Each layer is then a file there (`LayerSource::File`), mounted as EROFS from the file, so
/// layers can come while the VM runs. A VM without the share has its layers as disks attached at boot, and
/// that is no error; a layer named under `/layers` then is, at `prepare`.
fn layers_share() -> Result<(), String> {
    let at = format!("/newroot{LAYERS_AT}");
    step("mkdir /newroot/layers", fs::create_dir_all(&at))?;
    let flags = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV;
    match mount(
        LAYERS_TAG,
        at.as_str(),
        "virtiofs",
        flags,
        None::<&std::ffi::CStr>,
    ) {
        Ok(()) => crate::linux::log("the engine's layers are shared at /layers"),
        // No device with that tag (EINVAL), or a kernel without virtio-fs (ENODEV).
        Err(rustix::io::Errno::INVAL | rustix::io::Errno::NODEV) => {}
        Err(why) => crate::linux::log(&format!(
            "the layer share is there and cannot be mounted: {why}"
        )),
    }
    Ok(())
}
