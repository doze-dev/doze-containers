//! What process 1 does before it can serve: the mounts a system needs, a root that `pivot_root` accepts, the
//! loopback interface, and the control device.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsFd;

use rustix::mount::{MountFlags, mount, mount_move, mount_remount};
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, recv, send, socket};
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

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
    let socket = socket(AddressFamily::NETLINK, SocketType::RAW, None)?; // protocol 0 is NETLINK_ROUTE
    send(&socket, &link_up(1), SendFlags::empty())?;
    let mut reply = [0u8; 256];
    let (read, _) = recv(&socket, &mut reply, RecvFlags::empty())?;
    match ack(reply.get(..read).unwrap_or_default()) {
        Some(Ok(())) => Ok(()),
        Some(Err(errno)) => Err(io::Error::from_raw_os_error(errno)),
        None => Err(io::Error::other("the kernel did not acknowledge")),
    }
}

/// The control device: the second virtio console if the host gave one (then kernel messages keep the first to
/// themselves), otherwise the first. Returns it open for reading and writing, raw, and whether it is shared with
/// the kernel's messages.
pub(crate) fn control_device() -> Result<(File, bool), String> {
    let open = |path: &str| OpenOptions::new().read(true).write(true).open(path);
    // The node /dev/hvc1 is there whether or not the host gave a second console; opening it is what tells.
    let (device, shared) = match open("/dev/hvc1") {
        Ok(device) => (device, false),
        Err(_) => (step("open /dev/hvc0", open("/dev/hvc0"))?, true),
    };
    let mut termios = step("tcgetattr", tcgetattr(&device))?;
    termios.make_raw();
    step(
        "tcsetattr",
        tcsetattr(&device, OptionalActions::Now, &termios),
    )?;
    // Exclusive: from now on nobody without CAP_SYS_ADMIN can open this console, which keeps a container that
    // makes itself a device node for it (CAP_MKNOD is a default capability) off the control channel.
    step("TIOCEXCL", rustix::termios::ioctl_tiocexcl(&device))?;
    if shared {
        // Kernel messages on the channel are passed over as noise, but one that lands inside a frame's line
        // would break the frame: only emergencies get through from here on.
        let _ = fs::write("/proc/sys/kernel/printk", "1");
    }
    Ok((device, shared))
}
