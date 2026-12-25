//! Connections and where they come from: a vsock port, a Unix socket, or the agent's own standard streams.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{
    AddressFamily, Shutdown, SocketFlags, SocketType, accept_with, listen, shutdown, socket_with,
};
use rustix::time::Timespec;

use crate::link::Link;
use crate::sys;

/// One end of a connection: a socket, or (for the agent under `--stdio`) a pipe.
#[derive(Debug)]
pub(crate) struct Conn(OwnedFd);

impl Conn {
    pub(crate) fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match rustix::io::read(&self.0, &mut *buffer) {
                Err(Errno::INTR) => {}
                other => return Ok(other?),
            }
        }
    }

    pub(crate) fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match rustix::io::write(&self.0, bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => bytes = bytes.get(written..).unwrap_or_default(),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// One end of a socket pair, as a connection: what a stream session's handler is given.
    pub(crate) fn from_unix(stream: std::os::unix::net::UnixStream) -> Self {
        Self(OwnedFd::from(stream))
    }

    /// A connected socket of any kind (vsock, TCP), as a connection.
    pub(crate) fn from_fd(socket: OwnedFd) -> Self {
        Self(socket)
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(rustix::io::fcntl_dupfd_cloexec(&self.0, 3)?))
    }

    /// Closes both directions for every holder of the connection, which also wakes a thread blocked reading it.
    pub(crate) fn close(&self) {
        let _ = shutdown(&self.0, Shutdown::Both);
    }

    /// Ends this side's writing only: the other end reads the end of the stream and may go on writing.
    pub(crate) fn close_write(&self) {
        let _ = shutdown(&self.0, Shutdown::Write);
    }

    /// Whether the other end is gone altogether (not merely done writing).
    pub(crate) fn hung_up(&self) -> bool {
        self.polled(PollFlags::empty())
    }

    /// Whether the other end will write nothing more: gone altogether, or done writing.
    pub(crate) fn done_writing(&self) -> bool {
        self.polled(PollFlags::RDHUP)
    }

    /// Whether the other end is gone, or `also` is true of it, now.
    fn polled(&self, also: PollFlags) -> bool {
        let mut waiting = [PollFd::new(&self.0, PollFlags::OUT | also)];
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let polled = poll(&mut waiting, Some(&now));
        let events = waiting.first().map_or(PollFlags::empty(), PollFd::revents);
        let gone = PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL;
        polled.is_err() || events.intersects(gone | also)
    }

    /// Bounds how long a read may wait; `None` waits for ever. Only sockets have such a bound.
    pub(crate) fn read_within(&self, limit: Option<Duration>) {
        let _ = set_socket_timeout(&self.0, Timeout::Recv, limit);
    }
}

impl crate::session::Wire for Conn {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        Conn::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        Conn::write_all(self, bytes)
    }
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        crate::session::write_two_with(head, payload, |parts| {
            rustix::io::writev(&self.0, parts).map_err(io::Error::from)
        })
    }
    fn close(&self) {
        Conn::close(self);
    }
}

/// Where the agent's connections come from.
#[derive(Debug)]
pub(crate) enum Listener {
    /// A Unix socket (the agent as a child of the engine on a Linux host).
    Unix(UnixListener),
    /// A vsock port (the agent in the VM).
    Vsock(OwnedFd),
    /// The agent's standard input and output: one connection, and when it ends there is no other.
    Stdio(bool),
}

impl Listener {
    pub(crate) fn unix(path: &Path) -> io::Result<Self> {
        let _ = std::fs::remove_file(path);
        Ok(Self::Unix(UnixListener::bind(path)?))
    }

    pub(crate) fn vsock(port: u32) -> io::Result<Self> {
        let socket = socket_with(
            AddressFamily::VSOCK,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;
        sys::vsock_bind(socket.as_fd(), port)?;
        listen(&socket, 128)?;
        Ok(Self::Vsock(socket))
    }
}

impl Link for Listener {
    /// The reading end and the writing end (the same socket twice, or two pipes).
    type Conn = (Conn, Conn);

    fn accept(&mut self) -> io::Result<Option<Self::Conn>> {
        let socket = match self {
            Self::Unix(listener) => OwnedFd::from(listener.accept()?.0),
            Self::Vsock(listener) => loop {
                match accept_with(&*listener, SocketFlags::CLOEXEC) {
                    Err(Errno::INTR) => {}
                    other => break other?,
                }
            },
            Self::Stdio(taken) => {
                if std::mem::replace(taken, true) {
                    return Ok(None);
                }
                let dup = |fd| rustix::io::fcntl_dupfd_cloexec(fd, 3).map(Conn);
                return Ok(Some((
                    dup(rustix::stdio::stdin())?,
                    dup(rustix::stdio::stdout())?,
                )));
            }
        };
        let conn = Conn(socket);
        Ok(Some((conn.try_clone()?, conn)))
    }
}
