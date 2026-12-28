//! Ending a thread that waits on a listening socket, from another thread.
//!
//! The thread waits in `poll` for its socket and for one end of a pipe; [`Closer::close`] writes to the other end. So a
//! close needs nothing of the network and nothing of the socket. Neither would do on both systems: macOS refuses to
//! shut down a socket that is not connected (`ENOTCONN`, and the `accept` goes on waiting), and a connection of our own
//! to the port may reach something else: another program that holds the port on 127.0.0.1 beside our wildcard (macOS),
//! or the container itself (the kernel's translation of published ports, on a Linux host).

use std::io::{self, PipeReader, PipeWriter, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, recvfrom};

/// How long [`Closer::close`] waits for the thread to let its socket go: it may be in the middle of a wake.
const LET_GO: Duration = Duration::from_secs(2);

/// Ends the wait of the thread that has the [`Open`] made with it.
#[derive(Debug)]
pub(crate) struct Closer {
    wake: PipeWriter,
    released: Arc<AtomicBool>,
}

/// The serving thread's half; dropping it says that the socket is let go, so the socket is dropped first.
pub(crate) struct Open {
    closing: PipeReader,
    released: Arc<AtomicBool>,
}

/// What ended a wait.
#[derive(Debug, PartialEq, Eq)]
enum Woke {
    Closed,
    /// The socket has something (or an error to read).
    Ready,
    /// The time is over, or a signal came.
    Nothing,
}

/// What [`Open::datagram`] came back with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Datagram {
    Closed,
    /// So many bytes, from there.
    From(usize, SocketAddr),
    /// None came in the time given.
    None,
}

/// The two halves for one socket and its thread.
///
/// # Errors
/// No descriptor is left for the pipe.
pub(crate) fn pair() -> io::Result<(Closer, Open)> {
    let (closing, wake) = io::pipe()?;
    let released = Arc::new(AtomicBool::new(false));
    let theirs = Arc::clone(&released);
    let open = Open {
        closing,
        released: theirs,
    };
    Ok((Closer { wake, released }, open))
}

impl Closer {
    /// Ends the thread's wait, and returns once it has dropped its socket: the port is free only then, and a restart
    /// binds it again at once (`docker restart` of a published-port container failed 9 times in 20 with "failed to bind
    /// host port").
    pub(crate) fn close(&self) {
        // Never read, so that it ends every wait from now on.
        let _ = (&self.wake).write_all(&[0]);
        let until = Instant::now() + LET_GO;
        while !self.released.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.released.store(true, Ordering::Release);
    }
}

impl Open {
    fn wait(&self, socket: impl AsFd, most: Option<Duration>) -> Woke {
        let mut fds = [
            PollFd::new(&self.closing, PollFlags::IN),
            PollFd::new(&socket, PollFlags::IN),
        ];
        let most = most.and_then(|most| Timespec::try_from(most).ok());
        match poll(&mut fds, most.as_ref()) {
            Err(Errno::INTR) | Ok(0) => return Woke::Nothing,
            Err(_) => {
                // The kernel has no memory for it: the wait begins again after a moment.
                super::ports::accept_failed();
                return Woke::Nothing;
            }
            Ok(_) => {}
        }
        let [closing, socket] = &fds;
        if !closing.revents().is_empty() {
            Woke::Closed
        } else if socket.revents().is_empty() {
            Woke::Nothing
        } else {
            Woke::Ready
        }
    }

    /// Gives each connection of `listener` to `take` until the closer closes it; the listener is let go on return.
    pub(crate) fn accept(self, listener: TcpListener, mut take: impl FnMut(TcpStream)) {
        // A client may leave between the wait and the `accept`, which would then wait itself, where no close ends it.
        let _ = listener.set_nonblocking(true);
        loop {
            match self.wait(&listener, None) {
                Woke::Closed => break,
                Woke::Nothing => continue,
                Woke::Ready => {}
            }
            match listener.accept() {
                // macOS hands the listener's flag on to what it accepts.
                Ok((connection, _)) if connection.set_nonblocking(false).is_ok() => {
                    take(connection);
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => super::ports::accept_failed(),
            }
        }
        drop(listener);
    }

    /// The next datagram of `socket` into `room`, for at most `most`. The socket itself stays a blocking one: the
    /// threads that send answers have copies of it, and a send must wait for room.
    pub(crate) fn datagram(
        &self,
        socket: &UdpSocket,
        room: &mut [u8],
        most: Option<Duration>,
    ) -> Datagram {
        match self.wait(socket, most) {
            Woke::Closed => return Datagram::Closed,
            Woke::Nothing => return Datagram::None,
            Woke::Ready => {}
        }
        match recvfrom(socket, room, RecvFlags::DONTWAIT) {
            Ok((n, _, Some(from))) => {
                SocketAddr::try_from(from).map_or(Datagram::None, |from| Datagram::From(n, from))
            }
            // Not there after all: the datagram was dropped between the wait and the read.
            Ok(_) | Err(Errno::WOULDBLOCK | Errno::INTR) => Datagram::None,
            Err(_) => {
                super::ports::accept_failed();
                Datagram::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::Read;

    use super::*;

    /// Runs `serve` on a thread and closes it after a moment; how long the close took.
    fn closed_after_a_moment(serve: impl FnOnce(Open) + Send + 'static) -> Duration {
        let (closer, open) = pair().unwrap();
        let thread = std::thread::spawn(move || serve(open));
        std::thread::sleep(Duration::from_millis(50));
        let from = Instant::now();
        closer.close();
        let took = from.elapsed();
        assert!(closer.released.load(Ordering::Acquire), "{took:?}");
        thread.join().unwrap();
        took
    }

    #[test]
    fn a_close_ends_an_accept_nobody_connects_to() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let took = closed_after_a_moment(|open| open.accept(listener, |_| panic!("nobody came")));
        assert!(took < Duration::from_secs(1), "{took:?}");
        assert!(TcpStream::connect(at).is_err(), "it still listens");
    }

    #[test]
    fn a_close_ends_a_wait_for_a_datagram_nobody_sends() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = socket.local_addr().unwrap();
        let took = closed_after_a_moment(move |open| {
            assert_eq!(open.datagram(&socket, &mut [0; 8], None), Datagram::Closed);
            drop(socket);
        });
        assert!(took < Duration::from_secs(1), "{took:?}");
        UdpSocket::bind(at).unwrap();
    }

    #[test]
    fn a_close_before_the_wait_ends_it_too() {
        let (closer, open) = pair().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closing = std::thread::spawn(move || closer.close());
        std::thread::sleep(Duration::from_millis(50));
        open.accept(listener, |_| panic!("nobody came"));
        closing.join().unwrap();
    }

    #[test]
    fn a_connection_taken_waits_for_its_bytes() {
        let (closer, open) = pair().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let (told, heard) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            open.accept(listener, |mut connection| {
                let mut byte = [0];
                told.send(connection.read_exact(&mut byte).map(|()| byte))
                    .unwrap();
            });
        });
        let mut client = TcpStream::connect(at).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        client.write_all(b"x").unwrap();
        assert_eq!(heard.recv().unwrap().unwrap(), *b"x");
        closer.close();
        thread.join().unwrap();
    }

    /// A socket that is ready and cannot be read is ready again at once: the thread went round without a pause.
    #[test]
    fn a_socket_that_fails_is_read_again_after_a_moment() {
        let (_closer, open) = pair().unwrap();
        let nobody = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = nobody.local_addr().unwrap();
        // Before that port is free again: Linux may give it to this one, which then hears itself.
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        drop(nobody);
        socket.connect(at).unwrap();
        // Refused, which the next read says.
        socket.send(b"ping").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let from = Instant::now();
        let most = Some(Duration::from_secs(10));
        assert_eq!(open.datagram(&socket, &mut [0; 8], most), Datagram::None);
        let took = from.elapsed();
        let moment = Duration::from_millis(50)..Duration::from_secs(5);
        assert!(moment.contains(&took), "{took:?}");
    }

    #[test]
    fn a_datagram_comes_with_its_sender_and_none_after_the_time() {
        let (_closer, open) = pair().unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut room = [0; 8];
        let most = Some(Duration::from_millis(20));
        assert_eq!(open.datagram(&socket, &mut room, most), Datagram::None);
        client
            .send_to(b"ping", socket.local_addr().unwrap())
            .unwrap();
        let from = client.local_addr().unwrap();
        let got = open.datagram(&socket, &mut room, Some(Duration::from_secs(10)));
        assert_eq!(got, Datagram::From(4, from));
        assert_eq!(room.get(..4), Some(&b"ping"[..]));
    }
}
