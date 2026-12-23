//! Connections the engine asks the agent to make into containers, each handed over as a stream.
//!
//! `dial` connects; the connection then waits, untouched, for the engine to open a stream connection with the
//! ticket. From then on bytes are copied both ways with nothing held in between: a slow reader on either side
//! holds the other back through TCP's own flow control. The end of one direction is passed on as a half-close
//! and the other direction goes on. A UDP `dial` waits the same way under its ticket; what its stream then
//! carries is in `dialudp`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::Frame;
use doze_containers_proto::{ErrorCode, Fault, wire};

use crate::linux::conn::Conn;
use crate::linux::host;
use crate::linux::net::dialudp;
use crate::linux::net::dialwait::{self, Pending};
use crate::runtime::Carries;

/// How long a connection waits for the engine to come for it.
const UNCLAIMED: Duration = Duration::from_secs(30);
/// How long connecting to the container's port may take.
const CONNECT: Duration = Duration::from_secs(5);

/// What was dialled: a TCP connection, or a UDP socket connected to the container's port.
enum Made {
    Tcp(TcpStream),
    Udp(UdpSocket),
}

impl Made {
    fn try_clone(&self) -> std::io::Result<Self> {
        Ok(match self {
            Self::Tcp(stream) => Self::Tcp(stream.try_clone()?),
            Self::Udp(socket) => Self::Udp(socket.try_clone()?),
        })
    }

    /// Ends it for every holder, which wakes whoever is reading it.
    fn close(&self) {
        match self {
            Self::Tcp(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::Udp(socket) => dialudp::close(socket),
        }
    }
}

#[derive(Default)]
struct Inner {
    waiting: HashMap<String, (Made, Instant)>,
    /// Dials still connecting (a port that may not listen yet), and how long they may take.
    pending: HashMap<String, (Arc<Pending>, Duration)>,
    /// Every dial that waits, these and the dial port's, by its container: given up when that ends.
    dialling: Vec<(String, Arc<Pending>)>,
    /// The two ends of every connection being copied, to close them all when the engine goes.
    live: Vec<(String, Conn, Made)>,
    /// Where each published TCP port is reached, from the last firewall policy: what the dial port may connect to.
    targets: HashMap<(String, u16), std::net::IpAddr>,
    /// Containers whose every TCP port the dial port may connect to (they have a `.doze` name), from the same policy.
    named: HashMap<String, std::net::IpAddr>,
}

/// The dialled connections, waiting and live.
#[derive(Clone, Default)]
pub(crate) struct Dials(Arc<Mutex<Inner>>);

impl Dials {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Connects to `to` and keeps the connection under `ticket`. For UDP nothing is sent: the socket is made
    /// and pointed at `to`, and a port nobody listens on shows only as datagrams that are never answered.
    pub(crate) fn dial(
        &self,
        (container, to): (&str, SocketAddr),
        ticket: &str,
        carries: Carries,
    ) -> Result<(), Fault> {
        let mut inner = self.lock();
        inner
            .waiting
            .retain(|_, (_, since)| since.elapsed() < UNCLAIMED);
        if inner.waiting.contains_key(ticket)
            || inner.pending.contains_key(ticket)
            || inner.live.iter().any(|(live, _, _)| live == ticket)
        {
            return Err(Fault::new(
                ErrorCode::Conflict,
                "the stream ticket is in use",
            ));
        }
        let waits = match carries {
            Carries::TcpWithin(ms) => Some((ms, None)),
            Carries::UdpWithin(ms, pid) => Some((ms, Some(pid))),
            Carries::Tcp | Carries::Udp => None,
        };
        if let Some((ms, udp)) = waits {
            let bound = Duration::from_millis(ms);
            let pending = Arc::new(Pending::default());
            inner
                .pending
                .insert(ticket.to_owned(), (pending.clone(), bound));
            inner.dialling.push((container.to_owned(), pending.clone()));
            drop(inner);
            let (dials, ticket) = (self.clone(), ticket.to_owned());
            std::thread::spawn(move || {
                let wanted = || pending.wanted();
                let made = match udp {
                    None => dialwait::connect(to, bound, &wanted).map(|stream| {
                        let _ = stream.set_nodelay(true);
                        Made::Tcp(stream)
                    }),
                    Some(pid) if dialudp::wait_bound(pid, to.port(), bound, &wanted) => {
                        dialudp::socket(to)
                            .map(Made::Udp)
                            .map_err(|e| host(format!("a UDP socket to {to}"), e))
                    }
                    Some(_) => Err(dialwait::unwanted(to)),
                };
                let mut inner = dials.lock();
                inner.dialling.retain(|(_, p)| !Arc::ptr_eq(p, &pending));
                let outcome = made.map(|made| {
                    inner.waiting.insert(ticket, (made, Instant::now()));
                });
                drop(inner);
                pending.settle(outcome);
            });
            return Ok(());
        }
        drop(inner);
        let made = match carries {
            Carries::Tcp => {
                let stream = TcpStream::connect_timeout(&to, CONNECT)
                    .map_err(|e| host(format!("connecting to {to}"), e))?;
                let _ = stream.set_nodelay(true);
                Made::Tcp(stream)
            }
            Carries::TcpWithin(_) | Carries::UdpWithin(..) => return Ok(()),
            Carries::Udp => Made::Udp(
                dialudp::socket(to).map_err(|e| host(format!("a UDP socket to {to}"), e))?,
            ),
        };
        self.lock()
            .waiting
            .insert(ticket.to_owned(), (made, Instant::now()));
        Ok(())
    }

    /// The published ports and named containers of a new firewall policy: from now on the dial port connects to
    /// these and no others.
    pub(crate) fn publish(&self, policy: &doze_runspec::net::Policy) {
        let mut inner = self.lock();
        inner.targets = crate::link::dial_targets(&policy.published);
        inner.named = policy
            .named
            .iter()
            .map(|n| (n.container.clone(), n.container_ip))
            .collect();
    }

    /// A dial to `container` that begins to wait, to be given up when that ends; [`Dials::settled`] once it is over.
    pub(crate) fn begin(&self, container: &str) -> Arc<Pending> {
        let pending = Arc::new(Pending::default());
        let mut inner = self.lock();
        inner.dialling.push((container.to_owned(), pending.clone()));
        pending
    }

    /// A dial that waited is over.
    pub(crate) fn settled(&self, pending: &Arc<Pending>) {
        let mut inner = self.lock();
        inner.dialling.retain(|(_, p)| !Arc::ptr_eq(p, pending));
    }

    /// The first process of `container` has ended: no dial to it goes on, for its address may be another's next.
    pub(crate) fn ended(&self, container: &str) {
        let inner = self.lock();
        for (_, pending) in inner.dialling.iter().filter(|(c, _)| c == container) {
            pending.give_up();
        }
    }

    /// Where a port of a container is reached, if the policy publishes it or names the container.
    pub(crate) fn target(&self, container: &str, port: u16) -> Option<std::net::IpAddr> {
        let inner = self.lock();
        inner
            .targets
            .get(&(container.to_owned(), port))
            .or_else(|| inner.named.get(container))
            .copied()
    }

    /// Whether a connection waits under `ticket`.
    pub(crate) fn holds(&self, ticket: &str) -> bool {
        let inner = self.lock();
        inner.waiting.contains_key(ticket) || inner.pending.contains_key(ticket)
    }

    /// The engine came with `ticket`: after `greeting`, `conn` and the dialled connection are one. Returns
    /// `false` (and leaves `conn` alone) if nothing waits under that ticket. Blocks until both directions
    /// have ended.
    pub(crate) fn serve(&self, ticket: &str, conn: &Conn, greeting: &[u8]) -> bool {
        // A dial still connecting: wait for it (a little past its own bound), and say so if it failed.
        let pending = self.lock().pending.remove(ticket);
        if let Some((pending, bound)) = pending
            && let Err(fault) = pending.wait(bound + Duration::from_secs(2), &|| conn.hung_up())
        {
            if let Ok(line) = wire::encode(&Frame::Err { id: 0, fault }) {
                let _ = conn.write_all(&line);
            }
            conn.close();
            return true;
        }
        let Some((made, _)) = self.lock().waiting.remove(ticket) else {
            return false;
        };
        let (Ok(held), Ok(held_made)) = (conn.try_clone(), made.try_clone()) else {
            return true;
        };
        if conn.write_all(greeting).is_err() {
            return true;
        }
        self.lock().live.push((ticket.to_owned(), held, held_made));
        match made {
            Made::Tcp(stream) => copy(conn, stream),
            Made::Udp(socket) => dialudp::carry(conn, &socket, dialudp::IDLE),
        }
        self.lock().live.retain(|(live, _, _)| live != ticket);
        true
    }

    /// The engine has gone: every connection made for it is closed, at both ends.
    pub(crate) fn close_all(&self) {
        let mut inner = self.lock();
        inner.waiting.clear();
        inner.pending.clear();
        for (_, pending) in inner.dialling.drain(..) {
            pending.give_up();
        }
        for (_, conn, made) in inner.live.drain(..) {
            conn.close();
            made.close();
        }
    }
}

/// Copies a TCP connection and the engine's stream connection into each other until both directions end. The
/// two directions share the two descriptors (no duplicates: the agent's descriptors bound how many connections
/// it can carry at once).
pub(super) fn copy(conn: &Conn, stream: TcpStream) {
    let container = &stream;
    std::thread::scope(|scope| {
        let upward = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || {
                let mut buffer = vec![0u8; 256 * 1024];
                let mut to_container = container;
                while let Ok(read) = conn.read(&mut buffer) {
                    if read == 0
                        || to_container
                            .write_all(buffer.get(..read).unwrap_or_default())
                            .is_err()
                    {
                        break;
                    }
                }
                let _ = container.shutdown(Shutdown::Write);
            });
        if upward.is_err() {
            return;
        }
        let mut from_container = container;
        let mut buffer = vec![0u8; 256 * 1024];
        while let Ok(read) = from_container.read(&mut buffer) {
            if read == 0
                || conn
                    .write_all(buffer.get(..read).unwrap_or_default())
                    .is_err()
            {
                break;
            }
        }
        conn.close_write();
    });
    conn.close();
    let _ = stream.shutdown(Shutdown::Both);
}
