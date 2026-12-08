//! The vsock socket option `rustix` has no safe form of.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

/// Sets how much a vsock connection may have on its way at once (`SO_VM_SOCKETS_BUFFER_MAX_SIZE`, then
/// `SO_VM_SOCKETS_BUFFER_SIZE`): virtio-vsock's credit is this buffer, so one connection carries at most a buffer
/// per round trip. The kernel's default is 256 KiB.
///
/// # Errors
/// The kernel's refusal.
#[allow(unsafe_code)]
pub(crate) fn vsock_buffer(socket: BorrowedFd<'_>, bytes: u64) -> io::Result<()> {
    // linux/vm_sockets.h: SO_VM_SOCKETS_BUFFER_SIZE 0, SO_VM_SOCKETS_BUFFER_MAX_SIZE 2, both a u64 at level AF_VSOCK.
    for option in [2, 0] {
        let length =
            libc::socklen_t::try_from(size_of::<u64>()).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: setsockopt reads `length` bytes from the pointer, which is to a live u64 of exactly that size; the
        // descriptor is open (borrowed for the call).
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::AF_VSOCK,
                option,
                (&raw const bytes).cast(),
                length,
            )
        };
        if set != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
