//! The two calls that make a container a boundary: `bpf(2)` for the cgroup's device program, and `seccomp(2)`
//! for the system-call filter. Both take programs written elsewhere in the crate, as bytes; nothing is decided
//! here.

use std::ffi::c_long;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

/// The start of `union bpf_attr` as `BPF_PROG_LOAD` reads it. The kernel accepts a shorter attribute than its
/// own and takes the rest as zero.
#[repr(C)]
struct ProgLoad {
    prog_type: u32,
    insn_cnt: u32,
    insns: u64,
    license: u64,
    log_level: u32,
    log_size: u32,
    log_buf: u64,
    kern_version: u32,
    prog_flags: u32,
}

/// `bpf(BPF_PROG_LOAD)` of a `BPF_PROG_TYPE_CGROUP_DEVICE` program: `program` is whole 8-byte instructions
/// (`devfilter::bytes`). The kernel's verifier checks it; a program it refuses is an error here. Returns the
/// program's descriptor.
///
/// # Errors
/// Bytes that are not whole instructions; a kernel without `bpf(2)` or cgroup BPF; the verifier's refusal.
#[allow(unsafe_code)]
pub(crate) fn bpf_load_device_program(program: &[u8]) -> io::Result<OwnedFd> {
    const BPF_PROG_LOAD: c_long = 5;
    const BPF_PROG_TYPE_CGROUP_DEVICE: u32 = 15;
    if program.is_empty() || !program.len().is_multiple_of(8) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let attr = ProgLoad {
        prog_type: BPF_PROG_TYPE_CGROUP_DEVICE,
        insn_cnt: u32::try_from(program.len() / 8).map_err(|_| io::ErrorKind::InvalidInput)?,
        insns: program.as_ptr() as u64,
        // The program calls no helper, so its licence gates nothing; this is the crate's.
        license: c"Apache-2.0".as_ptr() as u64,
        log_level: 0,
        log_size: 0,
        log_buf: 0,
        kern_version: 0,
        prog_flags: 0,
    };
    // SAFETY: the kernel reads `size_of::<ProgLoad>()` bytes of `attr`, a live, initialised #[repr(C)] struct
    // laid out as the start of `union bpf_attr`. Its two pointers are to `program` (borrowed for the call,
    // `insn_cnt` whole instructions long, checked above) and to a NUL-terminated string constant; the kernel
    // copies both in and writes nothing back (no log buffer is given).
    let fd = unsafe {
        libc::syscall(
            libc::SYS_bpf,
            BPF_PROG_LOAD,
            &raw const attr,
            size_of::<ProgLoad>(),
        )
    };
    let fd = RawFd::try_from(fd)
        .ok()
        .filter(|fd| *fd >= 0)
        .ok_or_else(io::Error::last_os_error)?;
    // SAFETY: the kernel just returned `fd` as a new descriptor, which nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The start of `union bpf_attr` as `BPF_PROG_ATTACH` reads it.
#[repr(C)]
struct ProgAttach {
    target_fd: u32,
    attach_bpf_fd: u32,
    attach_type: u32,
    attach_flags: u32,
    replace_bpf_fd: u32,
}

/// `bpf(BPF_PROG_ATTACH)` with `BPF_CGROUP_DEVICE`: from now on the kernel asks `program` about every device a
/// process in `cgroup` opens or makes a node for. The cgroup keeps the program; the descriptors can be closed.
///
/// # Errors
/// The kernel's refusal.
#[allow(unsafe_code)]
pub(crate) fn bpf_attach_device_program(
    cgroup: BorrowedFd<'_>,
    program: BorrowedFd<'_>,
) -> io::Result<()> {
    const BPF_PROG_ATTACH: c_long = 8;
    const BPF_CGROUP_DEVICE: u32 = 6;
    let attr = ProgAttach {
        target_fd: cgroup.as_raw_fd().unsigned_abs(),
        attach_bpf_fd: program.as_raw_fd().unsigned_abs(),
        attach_type: BPF_CGROUP_DEVICE,
        attach_flags: 0,
        replace_bpf_fd: 0,
    };
    // SAFETY: the kernel reads `size_of::<ProgAttach>()` bytes of `attr`, a live, initialised #[repr(C)] struct
    // laid out as the start of `union bpf_attr`; it holds two open descriptors (borrowed for the call) and
    // numbers, no pointers, and nothing is written back.
    let done = unsafe {
        libc::syscall(
            libc::SYS_bpf,
            BPF_PROG_ATTACH,
            &raw const attr,
            size_of::<ProgAttach>(),
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `struct sock_fprog`: how many instructions, and where.
#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const u8,
}

/// `seccomp(SECCOMP_SET_MODE_FILTER)`: installs a classic-BPF system-call filter on this thread, for good; it
/// is inherited by every child and survives `execve`. `filter` is whole 8-byte instructions
/// (`seccomp::cbpf::Insn::bytes`).
///
/// The caller must have set `no_new_privs` or hold `CAP_SYS_ADMIN`; the kernel refuses otherwise.
///
/// # Errors
/// Bytes that are not whole instructions, more than 4096 of them, or the kernel's refusal.
#[allow(unsafe_code)]
pub(crate) fn seccomp_filter(filter: &[u8]) -> io::Result<()> {
    const SECCOMP_SET_MODE_FILTER: c_long = 1;
    if filter.is_empty() || !filter.len().is_multiple_of(8) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let program = SockFprog {
        len: u16::try_from(filter.len() / 8).map_err(|_| io::ErrorKind::InvalidInput)?,
        filter: filter.as_ptr(),
    };
    let no_flags: c_long = 0;
    // SAFETY: the kernel reads one `struct sock_fprog` from `program`, a live #[repr(C)] struct, and then
    // `len` instructions of 8 bytes from its pointer, which is `filter`, borrowed for the call and exactly that
    // long (checked above). It copies them and writes nothing back.
    let done = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            SECCOMP_SET_MODE_FILTER,
            no_flags,
            &raw const program,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
