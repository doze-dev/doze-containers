//! The system calls of the agent on a Linux host (`--host`): a mount namespace of its own, and loop devices for
//! EROFS layer files on a kernel that cannot mount them from a file.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

/// Gives the calling process a mount namespace of its own (`unshare(CLONE_NEWNS)`). Must be called before the
/// process has a second thread: the kernel refuses it for a process whose file-system context is shared.
///
/// # Errors
/// The kernel's refusal: no `CAP_SYS_ADMIN`, or threads already share the context.
#[allow(unsafe_code)]
pub(crate) fn unshare_mounts() -> io::Result<()> {
    // SAFETY: unshare takes a flag word and no pointer; with CLONE_NEWNS alone it changes only which mount
    // namespace this process sees, which no Rust invariant of this process depends on (no thread exists yet).
    let done = unsafe { libc::unshare(libc::CLONE_NEWNS) };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `LOOP_CTL_GET_FREE` (`<linux/loop.h>`): the number of a free loop device, made if there is none.
const LOOP_CTL_GET_FREE: libc::c_ulong = 0x4C82;
/// `LOOP_CONFIGURE` (Linux 5.8): attach a file and set its parameters in one call.
const LOOP_CONFIGURE: libc::c_ulong = 0x4C0A;
/// `LO_FLAGS_READ_ONLY`
pub(crate) const LO_FLAGS_READ_ONLY: u32 = 1;
/// `LO_FLAGS_AUTOCLEAR`: the device lets go of its file when the last user closes it (the mount's).
pub(crate) const LO_FLAGS_AUTOCLEAR: u32 = 4;
/// `LO_FLAGS_DIRECT_IO`: the file is read with direct I/O, so its pages are not cached twice.
pub(crate) const LO_FLAGS_DIRECT_IO: u32 = 16;

/// `struct loop_info64` of `<linux/loop.h>`.
#[repr(C)]
struct LoopInfo64 {
    device: u64,
    inode: u64,
    rdevice: u64,
    offset: u64,
    sizelimit: u64,
    number: u32,
    encrypt_type: u32,
    encrypt_key_size: u32,
    flags: u32,
    file_name: [u8; 64],
    crypt_name: [u8; 64],
    encrypt_key: [u8; 32],
    init: [u64; 2],
}

/// `struct loop_config` of `<linux/loop.h>`.
#[repr(C)]
struct LoopConfig {
    fd: u32,
    block_size: u32,
    info: LoopInfo64,
    reserved: [u64; 8],
}

/// Asks `/dev/loop-control` (open, borrowed) for a free loop device's number.
///
/// # Errors
/// The kernel's refusal.
#[allow(unsafe_code)]
pub(crate) fn loop_free(control: BorrowedFd<'_>) -> io::Result<u32> {
    // SAFETY: LOOP_CTL_GET_FREE takes no argument and passes no pointer; the descriptor is open (borrowed).
    let number = unsafe { libc::ioctl(control.as_raw_fd(), LOOP_CTL_GET_FREE as _) };
    u32::try_from(number).map_err(|_| io::Error::last_os_error())
}

/// Attaches `file` (open, borrowed) to the loop device `device` (open, borrowed) with `flags`, its name recorded as
/// `name` (cut at 63 bytes).
///
/// # Errors
/// The kernel's refusal: `EBUSY` when another process took the device first.
#[allow(unsafe_code)]
pub(crate) fn loop_configure(
    device: BorrowedFd<'_>,
    file: BorrowedFd<'_>,
    flags: u32,
    name: &CStr,
) -> io::Result<()> {
    let mut file_name = [0u8; 64];
    for (place, byte) in file_name.iter_mut().take(63).zip(name.to_bytes()) {
        *place = *byte;
    }
    let config = LoopConfig {
        fd: u32::try_from(file.as_raw_fd()).map_err(|_| io::ErrorKind::InvalidInput)?,
        block_size: 0,
        info: LoopInfo64 {
            device: 0,
            inode: 0,
            rdevice: 0,
            offset: 0,
            sizelimit: 0,
            number: 0,
            encrypt_type: 0,
            encrypt_key_size: 0,
            flags,
            file_name,
            crypt_name: [0; 64],
            encrypt_key: [0; 32],
            init: [0; 2],
        },
        reserved: [0; 8],
    };
    // SAFETY: LOOP_CONFIGURE reads exactly one `struct loop_config` through the pointer, which is to a live,
    // initialised value of that layout (`#[repr(C)]`, the kernel's field order and sizes) borrowed for the call;
    // both descriptors are open (borrowed for the call).
    let done = unsafe { libc::ioctl(device.as_raw_fd(), LOOP_CONFIGURE as _, &raw const config) };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    /// The layouts the kernel reads, by size: `struct loop_info64` is 232 bytes and `struct loop_config` 304.
    #[test]
    fn the_loop_structures_have_the_kernels_sizes() {
        assert_eq!(size_of::<super::LoopInfo64>(), 232);
        assert_eq!(size_of::<super::LoopConfig>(), 304);
    }
}
