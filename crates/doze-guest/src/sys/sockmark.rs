//! The socket mark (`SO_MARK`), which `rustix` has no safe form of.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

/// Marks what `socket` sends with `mark`, for nftables' `meta mark` (the agent's own sockets in the VM's namespace,
/// which the rules for `--network host` containers must leave alone: `linux/net/dns/sockets.rs`).
///
/// # Errors
/// The kernel's refusal (it needs `CAP_NET_ADMIN`, which the agent has).
#[allow(unsafe_code)]
pub(crate) fn socket_mark(socket: BorrowedFd<'_>, mark: u32) -> io::Result<()> {
    let length =
        libc::socklen_t::try_from(size_of::<u32>()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: setsockopt reads `length` bytes from the pointer, which is to a live u32 of exactly that size; the
    // descriptor is open (borrowed for the call).
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_MARK,
            (&raw const mark).cast(),
            length,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
