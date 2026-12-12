//! Socket options `rustix` has no safe form of: the socket mark (`SO_MARK`), and the few integer options the UDP road
//! to the Mac sets (`SO_RCVMARK`, `IP_RECVORIGDSTADDR`, `ICMP_FILTER`).

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

/// `SO_RCVMARK` (Linux 5.19, `asm-generic/socket.h`; the same number on arm64 and x86_64): each datagram read with
/// `recvmsg` comes with its packet's mark. The `libc` crate does not name it yet.
pub(crate) const SO_RCVMARK: i32 = 75;
/// `SOL_RAW`, the level of [`ICMP_FILTER`].
pub(crate) const SOL_RAW: i32 = 255;
/// `ICMP_FILTER`: a raw ICMP socket's mask of the types it is not given.
pub(crate) const ICMP_FILTER: i32 = 1;

/// Marks what `socket` sends with `mark`, for nftables' `meta mark` (the agent's own sockets in the VM's namespace,
/// which the rules for `--network host` containers must leave alone: `linux/net/dns/sockets.rs`).
///
/// # Errors
/// The kernel's refusal (it needs `CAP_NET_ADMIN`, which the agent has).
pub(crate) fn socket_mark(socket: BorrowedFd<'_>, mark: u32) -> io::Result<()> {
    socket_option(socket, libc::SOL_SOCKET, libc::SO_MARK, mark)
}

/// Sets the socket option `name` of `level` to the 32-bit `value`.
///
/// # Errors
/// The kernel's refusal.
#[allow(unsafe_code)]
pub(crate) fn socket_option(
    socket: BorrowedFd<'_>,
    level: i32,
    name: i32,
    value: u32,
) -> io::Result<()> {
    let length =
        libc::socklen_t::try_from(size_of::<u32>()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: setsockopt reads `length` bytes from the pointer, which is to a live u32 of exactly that size; the
    // descriptor is open (borrowed for the call).
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            name,
            (&raw const value).cast(),
            length,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
