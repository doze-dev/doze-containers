//! `recvmsg` with room for control messages, which `rustix` reads only for descriptors and credentials. The UDP
//! road to the Mac (`linux/net/hostloop_udp.rs`) reads each datagram's mark (`SO_RCVMARK`) with it. The control
//! messages come back as the kernel wrote them; `linux/net/cmsg.rs` reads them, in safe code.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsRawFd, BorrowedFd};

/// What one `recvmsg` gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Received {
    /// The datagram's length (at most the buffer's; more was cut off).
    pub(crate) length: usize,
    /// Who sent it, for an IPv4 socket.
    pub(crate) from: Option<SocketAddrV4>,
    /// How many bytes of the control buffer the kernel filled.
    pub(crate) control: usize,
}

/// Reads one datagram from an IPv4 UDP `socket` into `buffer`, and its control messages into `control`.
///
/// # Errors
/// The kernel's (a read timeout among them).
#[allow(unsafe_code)]
pub(crate) fn recv_with_control(
    socket: BorrowedFd<'_>,
    buffer: &mut [u8],
    control: &mut [u8],
) -> io::Result<Received> {
    // SAFETY: an all-zero sockaddr_in is a valid value of the type (integers and padding only).
    let mut from: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    let mut part = libc::iovec {
        iov_base: buffer.as_mut_ptr().cast(),
        iov_len: buffer.len(),
    };
    // SAFETY: an all-zero msghdr is a valid value of the type (null pointers, zero lengths and padding).
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_name = (&raw mut from).cast();
    header.msg_namelen = libc::socklen_t::try_from(size_of::<libc::sockaddr_in>())
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    header.msg_iov = &raw mut part;
    header.msg_iovlen = 1;
    header.msg_control = control.as_mut_ptr().cast();
    // `msg_controllen` is a usize under glibc and a u32 under musl (the VM's agent): one spelling for both.
    #[allow(clippy::useless_conversion)]
    let room = control.len().try_into();
    header.msg_controllen = room.map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: recvmsg writes at most `msg_namelen` bytes to the live sockaddr_in, at most `iov_len` bytes to the
    // caller's buffer and at most `msg_controllen` bytes to the caller's control buffer, all borrowed mutably for the
    // call; the descriptor is open (borrowed for the call). It writes nothing after it returns.
    let got = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut header, 0) };
    let length = usize::try_from(got).map_err(|_| io::Error::last_os_error())?;
    let sender = (i32::from(from.sin_family) == libc::AF_INET).then(|| {
        SocketAddrV4::new(
            Ipv4Addr::from(u32::from_be(from.sin_addr.s_addr)),
            u16::from_be(from.sin_port),
        )
    });
    #[allow(clippy::useless_conversion)] // as above
    let filled = usize::try_from(header.msg_controllen).unwrap_or(0);
    Ok(Received {
        length,
        from: sender,
        control: filled.min(control.len()),
    })
}
