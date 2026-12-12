//! The agent's own sockets to the Mac's side, marked (`OWN_MARK`): the rules made in the VM's namespace for
//! `--network host` containers (`dns/sockets.rs`) move TCP to the router and DNS to its port 53 to the agent, and
//! must let the agent's own connections and questions through, or they would come back to the agent.
//!
//! The mark changes nothing else: no other rule of the VM looks at it.

use std::io;
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::net::{AddressFamily, SocketFlags, SocketType};
use rustix::time::Timespec;

use super::dns::sockets::OWN_MARK;

/// A UDP socket on `local`, marked. A refused mark is not an error: the socket works as before, and only in the
/// VM's namespace with a `--network host` container running would its question come back to the agent.
pub(crate) fn udp(local: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(local)?;
    let _ = crate::sys::socket_mark(socket.as_fd(), OWN_MARK);
    Ok(socket)
}

/// A TCP connection to `to`, marked before it is made, waited for at most `wait`.
pub(crate) fn tcp(to: SocketAddr, wait: Duration) -> io::Result<TcpStream> {
    let family = if to.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    let socket: OwnedFd = rustix::net::socket_with(
        family,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    let _ = crate::sys::socket_mark(socket.as_fd(), OWN_MARK);
    match rustix::net::connect(&socket, &to) {
        Ok(()) => {}
        Err(rustix::io::Errno::INPROGRESS) => connected(&socket, wait)?,
        Err(e) => return Err(e.into()),
    }
    let stream = TcpStream::from(socket);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// Waits for a connect in progress on `socket` to end, at most `wait`: its error, if it failed.
fn connected(socket: &OwnedFd, wait: Duration) -> io::Result<()> {
    let until = Instant::now() + wait;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let timeout = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let mut fds = [PollFd::new(socket, PollFlags::OUT)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => break,
            Err(e) => return Err(e.into()),
        }
    }
    match rustix::net::sockopt::socket_error(socket)? {
        Ok(()) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
