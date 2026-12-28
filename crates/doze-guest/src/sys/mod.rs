//! Every `unsafe` block of the crate. Nothing here decides anything: each function is one system call (or the few
//! that cannot be separated) that `rustix` has no safe form of, with the reason it is sound written on the block.
//! The rest of the crate is safe code that calls these.

mod filters;
mod host;
mod recvmsg;
mod sockmark;
mod vsock;

pub(crate) use filters::{bpf_attach_device_program, bpf_load_device_program, seccomp_filter};
pub(crate) use host::{
    LO_FLAGS_AUTOCLEAR, LO_FLAGS_DIRECT_IO, LO_FLAGS_READ_ONLY, loop_configure, loop_free,
    unshare_mounts,
};
pub(crate) use recvmsg::recv_with_control;
pub(crate) use sockmark::{ICMP_FILTER, SO_RCVMARK, SOL_RAW, socket_mark, socket_option};
pub(crate) use vsock::vsock_buffer;

use std::ffi::{CStr, c_char, c_long};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

/// `CLONE_NEWNS`
pub(crate) const CLONE_NEWNS: u64 = 0x0002_0000;
/// `CLONE_NEWCGROUP`
pub(crate) const CLONE_NEWCGROUP: u64 = 0x0200_0000;
/// `CLONE_NEWUTS`
pub(crate) const CLONE_NEWUTS: u64 = 0x0400_0000;
/// `CLONE_NEWIPC`
pub(crate) const CLONE_NEWIPC: u64 = 0x0800_0000;
/// `CLONE_NEWPID`
pub(crate) const CLONE_NEWPID: u64 = 0x2000_0000;
/// `CLONE_NEWNET`
pub(crate) const CLONE_NEWNET: u64 = 0x4000_0000;
const CLONE_INTO_CGROUP: u64 = 0x2_0000_0000;

/// `struct clone_args` as of Linux 5.7 (`CLONE_ARGS_SIZE_VER2`, 88 bytes).
#[repr(C)]
#[derive(Default)]
struct CloneArgs {
    flags: u64,
    pidfd: u64,
    child_tid: u64,
    parent_tid: u64,
    exit_signal: u64,
    stack: u64,
    stack_size: u64,
    tls: u64,
    set_tid: u64,
    set_tid_size: u64,
    cgroup: u64,
}

/// What [`spawn`] starts.
pub(crate) struct Spawn<'a> {
    /// `CLONE_NEW*` flags for the child.
    pub(crate) namespaces: u64,
    /// The cgroup v2 directory the child is born in.
    pub(crate) cgroup: BorrowedFd<'a>,
    /// The program the child executes at once.
    pub(crate) exe: &'a CStr,
    /// Its arguments, `argv[0]` first.
    pub(crate) args: &'a [&'a CStr],
    /// The descriptors that become 0, 1, 2, ... in the child, in order. Each must be numbered at least
    /// `fds.len()`, so that putting one in place never overwrites another.
    pub(crate) fds: &'a [BorrowedFd<'a>],
}

/// The child's half of [`spawn`]: put the descriptors in place and execute. Never returns.
///
/// Only `dup2`, `close_range`, `execve` and `_exit` are called and nothing is allocated, because the child is a copy of one
/// thread of a process that has others: a lock another thread held (the allocator's) stays held for ever here.
#[allow(unsafe_code)]
fn become_program(fds: &[RawFd], exe: &CStr, argv: &[*const c_char]) -> ! {
    let envp: [*const c_char; 1] = [std::ptr::null()];
    for (target, fd) in (0..).zip(fds) {
        // SAFETY: dup2 takes two integers and touches no memory; `fd` is open (the caller borrowed it) and
        // `target` is below every source, so no source is overwritten before it is used.
        let placed = unsafe { libc::dup2(*fd, target) };
        if placed < 0 {
            // SAFETY: _exit only ends this process; it runs no destructors and takes no locks.
            unsafe { libc::_exit(125) }
        }
    }
    // Whatever else is open here is the agent's, or was open in the program that started it, and is nothing a container may
    // hold. Before Linux 5.11 the kernel refuses this, and each descriptor's own mark is what closes it.
    // SAFETY: close_range takes three integers and only marks descriptors of this process, whose table is its own.
    unsafe {
        libc::syscall(
            libc::SYS_close_range,
            fds.len(),
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    // SAFETY: `exe` is a NUL-terminated string, and `argv` and `envp` are arrays of pointers to NUL-terminated
    // strings that end with a null pointer; all of them outlive the call (they live in the caller's frame, which
    // this copy of the address space keeps until execve replaces it).
    unsafe { libc::execve(exe.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
    // SAFETY: as above; reached only when execve failed.
    unsafe { libc::_exit(125) }
}

/// `clone3` into new namespaces and a cgroup, then `execve` in the child. Returns the child's process id.
///
/// The child shares nothing with the caller (no `CLONE_VM`): it is a fork with extra flags, and it executes
/// `exe` before doing anything else.
///
/// # Errors
/// A descriptor numbered below `fds.len()`, or the kernel's refusal of the clone.
#[allow(unsafe_code)]
pub(crate) fn spawn(request: &Spawn<'_>) -> io::Result<u32> {
    let mut argv: Vec<*const c_char> = request.args.iter().map(|arg| arg.as_ptr()).collect();
    argv.push(std::ptr::null());
    let fds: Vec<RawFd> = request.fds.iter().map(AsRawFd::as_raw_fd).collect();
    let floor = RawFd::try_from(fds.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    if fds.iter().any(|fd| *fd < floor) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut args = CloneArgs {
        flags: request.namespaces | CLONE_INTO_CGROUP,
        exit_signal: u64::from(libc::SIGCHLD.unsigned_abs()),
        cgroup: u64::from(request.cgroup.as_raw_fd().unsigned_abs()),
        ..CloneArgs::default()
    };
    // SAFETY: clone3 reads `size_of::<CloneArgs>()` bytes from `args`, a live, fully initialised #[repr(C)]
    // struct laid out as the kernel's `struct clone_args`. With no CLONE_VM and no stack given, the child runs on
    // a copy-on-write copy of this stack, as after fork. No pointer in `args` is set, so the kernel writes
    // nothing back.
    let pid = unsafe { libc::syscall(libc::SYS_clone3, &raw mut args, size_of::<CloneArgs>()) };
    match pid {
        0 => become_program(&fds, request.exe, &argv),
        pid if pid < 0 => Err(io::Error::last_os_error()),
        pid => u32::try_from(pid).map_err(|_| io::ErrorKind::InvalidData.into()),
    }
}

/// `execve`: replaces this process with `path`. Returns only if the kernel refused, with why.
#[allow(unsafe_code)]
pub(crate) fn exec(path: &CStr, args: &[&CStr], env: &[&CStr]) -> io::Error {
    let mut argv: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
    argv.push(std::ptr::null());
    let mut envp: Vec<*const c_char> = env.iter().map(|entry| entry.as_ptr()).collect();
    envp.push(std::ptr::null());
    // SAFETY: `path` and every element of `argv` and `envp` point at NUL-terminated strings borrowed for the whole
    // call, and both arrays end with a null pointer.
    unsafe { libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
    io::Error::last_os_error()
}

/// `fork`. `Ok(None)` in the child, the child's process id in the parent.
///
/// Called only from the child program and the init, which have one thread; a fork of a process with several
/// would leave their locks held in the child.
///
/// # Errors
/// The kernel's refusal.
#[allow(unsafe_code)]
pub(crate) fn fork() -> io::Result<Option<u32>> {
    // SAFETY: fork takes no arguments. The callers are single-threaded (see above), so the child is a whole
    // copy of the program, not one thread of it, and may go on to do anything.
    let pid = unsafe { libc::fork() };
    match pid {
        0 => Ok(None),
        pid if pid < 0 => Err(io::Error::last_os_error()),
        pid => Ok(u32::try_from(pid).ok()),
    }
}

/// Takes ownership of a descriptor by its number.
///
/// For the child program only, whose descriptors 3 and 4 were put there by [`spawn`]: it calls this once for
/// each, first thing, and nothing else in the process knows those numbers.
#[allow(unsafe_code)]
pub(crate) fn take_fd(number: RawFd) -> OwnedFd {
    // SAFETY: the caller is the child program at its start, where `number` is open (spawn's dup2 put it there) and
    // owned by nothing else in this process, so this is the only owner and closing it on drop is right.
    unsafe { OwnedFd::from_raw_fd(number) }
}

/// Kills every process of the group `leader` leads.
///
/// # Errors
/// No such group.
pub(crate) fn kill_group(leader: u32) -> io::Result<()> {
    let leader = i32::try_from(leader)
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    let leader = leader.ok_or(io::ErrorKind::InvalidInput)?;
    Ok(rustix::process::kill_process_group(
        leader,
        rustix::process::Signal::KILL,
    )?)
}

/// `kill`: sends `signal` to the process `pid`.
///
/// # Errors
/// No such process, or a number that is not a signal.
#[allow(unsafe_code)]
pub(crate) fn kill(pid: u32, signal: i32) -> io::Result<()> {
    let pid = libc::pid_t::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
    if pid <= 0 {
        // 0 and negative numbers address process groups; this function is for one process.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: kill takes two integers and touches no memory of this process.
    let sent = unsafe { libc::kill(pid, signal) };
    if sent == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[allow(unsafe_code)]
fn every_signal() -> libc::sigset_t {
    let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: sigfillset writes a whole sigset_t through the pointer, which points at room for one.
    unsafe { libc::sigfillset(set.as_mut_ptr()) };
    // SAFETY: sigfillset initialised every byte of the set just above.
    unsafe { set.assume_init() }
}

/// Blocks (or unblocks) every signal for this thread, so that they can be taken one at a time with
/// [`wait_signal`]. The init blocks them; its child unblocks them before `execve`, which keeps the mask.
///
/// # Errors
/// The kernel's refusal, which does not happen for these arguments.
#[allow(unsafe_code)]
pub(crate) fn block_signals(block: bool) -> io::Result<()> {
    let set = every_signal();
    let how = if block {
        libc::SIG_BLOCK
    } else {
        libc::SIG_UNBLOCK
    };
    // SAFETY: sigprocmask reads one sigset_t through a pointer to a live, initialised one, and writes nothing
    // because the third argument is null.
    let done = unsafe { libc::sigprocmask(how, &raw const set, std::ptr::null_mut()) };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Waits for the next blocked signal and returns its number.
///
/// # Errors
/// Interrupted; the caller asks again.
#[allow(unsafe_code)]
pub(crate) fn wait_signal() -> io::Result<i32> {
    let set = every_signal();
    // SAFETY: sigwaitinfo reads one sigset_t through a pointer to a live, initialised one; the info pointer is
    // null, which the call allows, so it writes nothing.
    let signal = unsafe { libc::sigwaitinfo(&raw const set, std::ptr::null_mut()) };
    if signal > 0 {
        Ok(signal)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `struct mount_attr` (`MOUNT_ATTR_SIZE_VER0`, 32 bytes).
#[repr(C)]
struct MountAttr {
    attr_set: u64,
    attr_clr: u64,
    propagation: u64,
    userns_fd: u64,
}

/// What [`mount_setattr`] changes on a mount.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AttrChange {
    /// `MOUNT_ATTR_*` bits to set.
    pub(crate) set: u64,
    /// `MOUNT_ATTR_*` bits to clear.
    pub(crate) clear: u64,
    /// An `MS_*` propagation number, or 0 to leave it.
    pub(crate) propagation: u64,
    /// The whole tree under the mount, not only it.
    pub(crate) recursive: bool,
}

/// `mount_setattr` on the mount that `mount` (a descriptor of its root, or of a detached tree) refers to.
///
/// # Errors
/// The kernel's refusal (before Linux 5.12 there is no such call).
#[allow(unsafe_code)]
pub(crate) fn mount_setattr(mount: BorrowedFd<'_>, change: AttrChange) -> io::Result<()> {
    const AT_EMPTY_PATH: c_long = 0x1000;
    const AT_RECURSIVE: c_long = 0x8000;
    let attr = MountAttr {
        attr_set: change.set,
        attr_clr: change.clear,
        propagation: change.propagation,
        userns_fd: 0,
    };
    let flags = AT_EMPTY_PATH | if change.recursive { AT_RECURSIVE } else { 0 };
    let fd = c_long::from(mount.as_raw_fd());
    // SAFETY: the path is an empty NUL-terminated string (AT_EMPTY_PATH makes the call act on `fd` itself), and
    // the kernel reads `size_of::<MountAttr>()` bytes from `attr`, a live, initialised #[repr(C)] struct laid out
    // as its `struct mount_attr`. It writes nothing back.
    let done = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            fd,
            c"".as_ptr(),
            flags,
            &raw const attr,
            size_of::<MountAttr>(),
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Binds a socket made with `AF_VSOCK` to `port` on any address of this machine (`VMADDR_CID_ANY`).
///
/// # Errors
/// The kernel's refusal: no vsock transport, or the port is taken.
#[allow(unsafe_code)]
pub(crate) fn vsock_bind(socket: BorrowedFd<'_>, port: u32) -> io::Result<()> {
    // SAFETY: an all-zero sockaddr_vm is a valid value of the type (integers and padding only).
    let mut address: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    address.svm_family =
        libc::sa_family_t::try_from(libc::AF_VSOCK).map_err(|_| io::ErrorKind::InvalidInput)?;
    address.svm_port = port;
    address.svm_cid = libc::VMADDR_CID_ANY;
    let length = libc::socklen_t::try_from(size_of::<libc::sockaddr_vm>())
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: bind reads `length` bytes from the pointer, which is to a live, initialised sockaddr_vm of exactly
    // that size; the descriptor is open (borrowed for the call).
    let bound = unsafe { libc::bind(socket.as_raw_fd(), (&raw const address).cast(), length) };
    if bound == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Connects a socket made with `AF_VSOCK` to `port` of the host (`VMADDR_CID_HOST`): a connection the VM opens to
/// its helper on the Mac (the DNS of `linux/net/hostdns.rs`).
///
/// # Errors
/// The kernel's refusal: no vsock transport, or nothing listens on the port.
#[allow(unsafe_code)]
pub(crate) fn vsock_connect_host(socket: BorrowedFd<'_>, port: u32) -> io::Result<()> {
    // SAFETY: an all-zero sockaddr_vm is a valid value of the type (integers and padding only).
    let mut address: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    address.svm_family =
        libc::sa_family_t::try_from(libc::AF_VSOCK).map_err(|_| io::ErrorKind::InvalidInput)?;
    address.svm_port = port;
    address.svm_cid = libc::VMADDR_CID_HOST;
    let length = libc::socklen_t::try_from(size_of::<libc::sockaddr_vm>())
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: connect reads `length` bytes from the pointer, which is to a live, initialised sockaddr_vm of exactly
    // that size; the descriptor is open (borrowed for the call).
    let connected =
        unsafe { libc::connect(socket.as_raw_fd(), (&raw const address).cast(), length) };
    if connected == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Puts `SIGPIPE` back to its default (to end the process). Rust's runtime ignores it in the agent, an ignored
/// signal stays ignored across `execve`, and a container's program must start as it would under any shell.
#[allow(unsafe_code)]
pub(crate) fn default_sigpipe() {
    // SAFETY: signal with SIG_DFL installs no handler and passes no pointer of ours; it only resets the
    // disposition of one signal for this process, which is about to execve.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

/// Ties a socket to one network interface (`SO_BINDTODEVICE`): it sends by that interface and hears only what
/// arrives on it, whatever the routes say. The DHCP client needs this before the machine has an address or a
/// route at all.
///
/// # Errors
/// The kernel's refusal: no such interface, or a name longer than an interface's can be.
#[allow(unsafe_code)]
pub(crate) fn bind_to_device(socket: BorrowedFd<'_>, interface: &str) -> io::Result<()> {
    let name = interface.as_bytes();
    let length = libc::socklen_t::try_from(name.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: setsockopt reads `length` bytes from the pointer, which is to the caller's string of exactly
    // that length, borrowed for the call; the descriptor is open (borrowed for the call).
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            name.as_ptr().cast(),
            length,
        )
    };
    if set == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Asks the file system on `dir` to tell the device which of its free blocks hold nothing (`FITRIM`), all of
/// them, so that the host can give their space back. Gives how many bytes the file system reported trimmed.
///
/// # Errors
/// The kernel's refusal: a file system or device that does not support it, or no permission.
#[allow(unsafe_code)]
pub(crate) fn fitrim(dir: BorrowedFd<'_>) -> io::Result<u64> {
    /// `struct fstrim_range` of `<linux/fs.h>`.
    #[repr(C)]
    struct FstrimRange {
        start: u64,
        len: u64,
        minlen: u64,
    }
    /// `_IOWR('X', 121, struct fstrim_range)`.
    const FITRIM: u32 = 0xC018_5879;
    let mut range = FstrimRange {
        start: 0,
        len: u64::MAX,
        minlen: 0,
    };
    // SAFETY: FITRIM reads and writes exactly one `struct fstrim_range` through the pointer, which is to a
    // live, initialised value of that layout (three u64, `#[repr(C)]`) borrowed for the call; the descriptor is
    // open (borrowed for the call).
    let done = unsafe { libc::ioctl(dir.as_raw_fd(), FITRIM as _, &raw mut range) };
    if done == 0 {
        Ok(range.len)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Grows the ext4 file system the descriptor is on to `blocks` blocks of its own size, while it is mounted
/// (`EXT4_IOC_RESIZE_FS`, what `resize2fs` does online). The device must already be that large.
///
/// # Errors
/// The kernel's refusal: not ext4, a size it cannot reach (beyond the device, or smaller), or no permission.
#[allow(unsafe_code)]
pub(crate) fn ext4_resize(dir: BorrowedFd<'_>, blocks: u64) -> io::Result<()> {
    /// `_IOW('f', 16, __u64)` of `<linux/ext4.h>`.
    const EXT4_IOC_RESIZE_FS: u32 = 0x4008_6610;
    let count = blocks;
    // SAFETY: EXT4_IOC_RESIZE_FS reads exactly one u64 through the pointer, which is to a live, initialised u64
    // borrowed for the call; the descriptor is open (borrowed for the call).
    let done = unsafe { libc::ioctl(dir.as_raw_fd(), EXT4_IOC_RESIZE_FS as _, &raw const count) };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
