//! Published UDP ports: one socket on the Mac for each binding, and for each client address a connected UDP
//! socket in the guest (the agent's `dial` with `"protocol":"udp"`), whose stream carries each datagram after a
//! two-byte big-endian length, both ways. A client's session ends after [`IDLE`] without a datagram either way.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::Op;
use doze_containers_proto::{Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::Engine;
use crate::agent::Duplex;

/// How long the agent waits, after a wake, for the container to bind the port a datagram woke it for: as long
/// as a TCP connection waits for its port to listen.
const WOKEN_WAIT_MS: u64 = 30_000;

/// The send buffer of a published UDP socket: room for the largest datagram, twice.
const SEND_BUFFER: usize = 2 * 65_536;

/// How long a client's session lives without a datagram.
const IDLE: Duration = Duration::from_secs(60);

/// One client's session: the stream to its socket in the guest, and when a datagram last went either way.
struct Session {
    to_guest: Box<dyn Duplex>,
    last: Arc<Mutex<Instant>>,
}

type Sessions = HashMap<SocketAddr, Session>;

/// How long until the first of `sessions` has been idle for [`IDLE`]: the longest the serving loop may wait
/// for a datagram before it must look. `None` with no session: it waits for as long as none comes.
fn next_expiry(sessions: &Sessions) -> Option<Duration> {
    let idle = |s: &Session| {
        s.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .elapsed()
    };
    let soonest = sessions
        .values()
        .map(|s| IDLE.saturating_sub(idle(s)))
        .min()?;
    // A wait of nothing is refused by the socket; a session that is due is looked at in a moment.
    Some(soonest.max(Duration::from_millis(10)))
}

/// A socket for `address`; an IPv6 one takes IPv6 only, as Docker's does beside its IPv4 one.
pub(super) fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        socket2::Type::DGRAM,
        None,
    )?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    // macOS sends no datagram larger than its send buffer, 9,216 bytes by default (`net.inet.udp.maxdgram`): an
    // answer from the container up to UDP's 65,507 must go back whole, as it does from Moby's proxy on Linux.
    socket.set_send_buffer_size(SEND_BUFFER)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

/// Reads one framed datagram from the guest's stream into `buf`; `None` at the end of the stream.
fn read_frame(from: &mut dyn Read, buf: &mut [u8]) -> Option<usize> {
    let mut length = [0u8; 2];
    from.read_exact(&mut length).ok()?;
    let length = usize::from(u16::from_be_bytes(length));
    from.read_exact(buf.get_mut(..length)?).ok()?;
    Some(length)
}

impl<F: Fs> Engine<F> {
    /// Carries datagrams between `socket` and the container's `port` until `closed` is set.
    pub(super) fn serve_udp(
        self: &Arc<Self>,
        id: &str,
        port: u16,
        socket: &UdpSocket,
        closed: &AtomicBool,
    ) {
        let mut sessions = Sessions::new();
        // Two bytes in front for the length the guest's stream is framed with: a datagram is received behind
        // them and sent on from the same buffer.
        let mut buf = vec![0u8; 65_536 + 2];
        while !closed.load(Ordering::Relaxed) {
            // The wait is for a datagram, and ends by itself only to expire a session: with none there is no
            // timer (a published UDP port used to wake once a second for as long as it existed, VM asleep or
            // not). `Bound::close` wakes it with a datagram of its own.
            let _ = socket.set_read_timeout(next_expiry(&sessions));
            // The wait itself asks for no address. `Bound::close` also shuts the socket down, which is what wakes
            // this thread on a Linux host, and a receive that a shutdown ends comes back with no datagram and no
            // sender: `recv_from` then reads an address the kernel never wrote, and std panics on one that
            // happens to look like IPv4 but is too short (the daemon aborts on a panic). So the thread waits in
            // `peek`, looks at `closed` (set before the shutdown), and only then takes the datagram that is
            // there with its sender.
            let waited = socket.peek(&mut [0u8; 1]);
            if closed.load(Ordering::Relaxed) {
                break;
            }
            let received = match (waited, buf.get_mut(2..)) {
                (Ok(_), Some(room)) => socket.recv_from(room),
                (Err(e), Some(_)) => Err(e),
                (_, None) => break,
            };
            #[cfg(test)]
            if received.is_err() {
                crate::testkit::wakes::woke(self, "udp");
            }
            sessions.retain(|_, s| {
                let live = s
                    .last
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .elapsed()
                    < IDLE;
                if !live {
                    s.to_guest.close();
                }
                live
            });
            let Ok((n, peer)) = received else {
                continue;
            };
            if closed.load(Ordering::Relaxed) {
                break;
            }
            let session = match sessions.entry(peer) {
                std::collections::hash_map::Entry::Occupied(found) => found.into_mut(),
                std::collections::hash_map::Entry::Vacant(free) => {
                    // A wake runs here, and other clients wait for it: their datagrams queue in the socket.
                    match self.udp_session(id, port, peer, socket) {
                        Ok(session) => free.insert(session),
                        Err(_) => continue,
                    }
                }
            };
            *session.last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
            let length = u16::try_from(n).unwrap_or(u16::MAX).to_be_bytes();
            if let Some(front) = buf.get_mut(..2) {
                front.copy_from_slice(&length);
            }
            let frame = buf.get(..n + 2).unwrap_or_default();
            if session.to_guest.write_all(frame).is_err() {
                sessions.remove(&peer);
            }
        }
        for session in sessions.values() {
            session.to_guest.close();
        }
    }

    /// A new client: the container is woken if it sleeps, the agent makes its socket, and a thread sends what
    /// comes back to the client. The container does not sleep while the session lives.
    fn udp_session(
        self: &Arc<Self>,
        id: &str,
        port: u16,
        peer: SocketAddr,
        socket: &UdpSocket,
    ) -> Result<Session, Fault> {
        let asleep = self
            .lock()
            .store
            .containers
            .get(id)
            .is_some_and(|c| c.asleep);
        // The port on this machine, which is the one the datagram was sent to.
        let host_port = socket.local_addr().map_or(port, |a| a.port());
        self.rouse(id, super::Trigger::Datagram { port: host_port })?;
        let agent = self.agent()?;
        let ticket = StreamTicket(format!(
            "d-{}-u{}",
            std::process::id(),
            super::ports::next_dial()
        ));
        let dial = || {
            agent.call(Op::Dial {
                container: id.to_owned(),
                port,
                address: None,
                stdio: ticket.clone(),
                protocol: Some("udp".into()),
                // A container just woken has not bound its port yet: the agent sends nothing until it has (or
                // the bound has passed), so the datagram that woke it is answered, not lost to "port
                // unreachable".
                wait_ms: if asleep { WOKEN_WAIT_MS } else { 0 },
            })
        };
        // The agent answers before the wait; only a container whose process is not there yet refuses.
        let begun = Instant::now();
        let mut dialled = dial();
        while asleep
            && dialled.is_err()
            && begun.elapsed() < Duration::from_secs(30)
            && self.pid_of(id) != 0
        {
            std::thread::sleep(Duration::from_millis(10));
            dialled = dial();
        }
        dialled?;
        let stream = agent.open_stream(&ticket)?;
        let io =
            |e: io::Error| super::fault(doze_containers_proto::ErrorCode::Internal, e.to_string());
        let to_guest = stream.split().map_err(io)?;
        let back = socket.try_clone().map_err(io)?;
        let last = Arc::new(Mutex::new(Instant::now()));
        let (engine, owner, seen) = (Arc::clone(self), id.to_owned(), Arc::clone(&last));
        self.carrying_udp(id, 1);
        self.tell_use(id);
        let spawned = std::thread::Builder::new()
            .name("udp".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let (mut stream, mut buf) = (stream, vec![0u8; 65_536]);
                while let Some(n) = read_frame(&mut stream, &mut buf) {
                    *seen.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                    let _ = back.send_to(buf.get(..n).unwrap_or_default(), peer);
                }
                engine.carrying_udp(&owner, -1);
                engine.touch_service(&owner);
            });
        if spawned.is_err() {
            self.carrying_udp(id, -1);
        }
        Ok(Session { to_guest, last })
    }

    fn carrying_udp(&self, id: &str, by: i32) {
        if let Some(runtime) = self.lock().runtime.get_mut(id) {
            runtime.carrying = runtime.carrying.saturating_add_signed(by);
        }
    }
}
