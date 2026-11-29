//! A UDP `dial`: a socket connected to a container's port, and the engine's stream connection carrying its
//! datagrams, each with its length before it ([`crate::datagram`]).
//!
//! Two copies, one each way. What the engine sends is cut back into datagrams and sent; a datagram the kernel
//! will not send (the container answered the last one with "port unreachable", say) is dropped, as UDP drops.
//! What the container sends is read one datagram at a time and written to the stream as one frame; while the
//! engine is slow to read, the socket's buffer fills and the kernel drops what does not fit, as UDP drops.
//! There is no end to a UDP conversation, so the stream ends when the engine closes its connection (either
//! half: there is no half-close here), when a length is malformed, or when nothing has passed either way for
//! [`IDLE`].

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::datagram::{Decoder, HEADER, MAX, header};
use crate::linux::conn::Conn;

/// How long a UDP stream lives with no datagram in either direction: Docker's own figure for a published UDP
/// port (its proxy forgets a client after 90 seconds).
pub(super) const IDLE: Duration = Duration::from_secs(90);

/// How often the copy from the container looks at the clock while nothing arrives.
const TICK: Duration = Duration::from_millis(500);

/// A UDP socket of the address family of `to`, connected to it: it sends there and hears only from there.
pub(super) fn socket(to: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = if to.is_ipv4() {
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
    } else {
        UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))?
    };
    socket.connect(to)?;
    Ok(socket)
}

/// Ends the socket for every holder: a read that is waiting returns at once.
pub(super) fn close(socket: &UdpSocket) {
    let _ = rustix::net::shutdown(socket, rustix::net::Shutdown::Both);
}

/// When a datagram last passed, either way.
#[derive(Clone)]
struct Last(Arc<Mutex<Instant>>);

impl Last {
    fn touch(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn ago(&self) -> Duration {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .elapsed()
    }
}

/// The engine's frames, as datagrams to the container, until the engine's bytes end or cannot be believed.
fn upward(from_engine: &Conn, socket: &UdpSocket, last: &Last) {
    let mut decoder = Decoder::new();
    let mut buffer = vec![0u8; 64 * 1024];
    while let Ok(read) = from_engine.read(&mut buffer) {
        if read == 0 {
            break;
        }
        let whole = decoder.push(buffer.get(..read).unwrap_or_default(), |datagram| {
            // An error here is about this datagram or the one before it, never about the stream.
            let _ = socket.send(datagram);
            last.touch();
        });
        if whole.is_err() {
            break;
        }
    }
}

/// The container's datagrams, as frames to the engine, until the stream is over, the engine stops taking
/// them, or nothing has passed for `idle`.
fn downward(conn: &Conn, socket: &UdpSocket, (last, over): (&Last, &AtomicBool), idle: Duration) {
    let _ = socket.set_read_timeout(Some(TICK.min(idle)));
    let mut frame = vec![0u8; HEADER + MAX];
    while !over.load(Ordering::Acquire) && last.ago() < idle {
        let received = socket.recv(frame.get_mut(HEADER..).unwrap_or_default());
        if over.load(Ordering::Acquire) {
            break;
        }
        let length = match received {
            Ok(length) => length,
            // Nothing yet, or the container's kernel said the last datagram found no listener: go on.
            Err(e) if is_passing(&e) => continue,
            Err(_) => break,
        };
        let Ok(length_bytes) = header(length) else {
            continue;
        };
        if let Some(head) = frame.get_mut(..HEADER) {
            head.copy_from_slice(&length_bytes);
        }
        if conn
            .write_all(frame.get(..HEADER + length).unwrap_or_default())
            .is_err()
        {
            break;
        }
        last.touch();
    }
}

fn is_passing(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionRefused, Interrupted, TimedOut, WouldBlock};
    matches!(
        error.kind(),
        WouldBlock | TimedOut | Interrupted | ConnectionRefused
    )
}

/// `conn` and `socket` are one until the stream ends. Blocks until then; both are closed when it returns.
pub(super) fn carry(conn: &Conn, socket: &UdpSocket, idle: Duration) {
    let (Ok(from_engine), Ok(to_container)) = (conn.try_clone(), socket.try_clone()) else {
        return;
    };
    let last = Last(Arc::new(Mutex::new(Instant::now())));
    let over = Arc::new(AtomicBool::new(false));
    let (touched, ended) = (last.clone(), over.clone());
    let engine = std::thread::spawn(move || {
        upward(&from_engine, &to_container, &touched);
        ended.store(true, Ordering::Release);
        close(&to_container);
    });
    downward(conn, socket, (&last, &over), idle);
    // Closing the engine's connection ends the other copy's read, if it has not ended already.
    conn.close();
    let _ = engine.join();
    close(socket);
}
