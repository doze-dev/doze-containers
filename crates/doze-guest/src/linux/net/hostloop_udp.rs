//! UDP from a container to the Mac (decision 0026): to the router (`host.docker.internal`, carried to the Mac's
//! loopback) and to the doze zone's block (the `.doze` names' addresses, carried to the same address on the Mac),
//! as `hostloop` carries TCP. What is pure (the request, the mark, the table of sessions) is `crate::udproad`.
//!
//! One UDP socket on 127.0.0.11 in the container's namespace takes what the rules move there
//! (`dns/sockets.rs`), each datagram with its mark, which says where it was going. One session per container
//! socket and destination: a thread of its own opens a vsock connection to the helper on port
//! [`super::hostloop::PORT`] with request version 3, then writes the container's datagrams to it, each with its
//! two-byte length (`crate::datagram`); a second thread reads the helper's and sends them back to the container
//! from 127.0.0.11, which the kernel's translation turns into its destination's address. An empty datagram from
//! the helper says the Mac's socket was refused, and an ICMP port unreachable goes to the container in its place.
//!
//! The socket's thread never waits on a session: a datagram goes to the session through a queue of
//! [`QUEUED`], and past that it is dropped, as UDP drops. A session ends after `udproad::IDLE` with no datagram either
//! way. At most `udproad::MOST` sessions per container and [`MOST`] for the agent; past those the container's
//! quietest session ends, or the datagram is dropped. When the helper does not carry the session (an older helper
//! has no version 3, or it is at its bound), its datagrams are dropped until it has been quiet for the idle time,
//! and the agent says so once.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, ipproto};
use rustix::time::Timespec;

use crate::datagram::{Decoder, MAX, encode};
use crate::linux::conn::Conn;
use crate::udproad::{self, Found, Key, Table};

/// The address of the listener (the DNS server's, Docker's embedded server's).
const ADDRESS: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 11);
/// The most sessions at once for the whole agent: each is two threads and a connection to the helper.
const MOST: usize = 1024;
/// The datagrams waiting for one session's thread.
const QUEUED: usize = 64;
/// How often a quiet session and the socket's thread look at the clock.
const TICK: Duration = Duration::from_millis(500);

static LIVE: AtomicUsize = AtomicUsize::new(0);
static SAID_REFUSED: AtomicBool = AtomicBool::new(false);
/// How many sessions asked the helper, ever (the tests read it).
static ASKED: AtomicUsize = AtomicUsize::new(0);

const RUNNING: u8 = 0;
const ENDED: u8 = 1;
const REFUSED: u8 = 2;

/// The listener and what answers through it.
pub(crate) struct Road {
    socket: UdpSocket,
    /// A raw ICMP socket in the container's namespace, bound to 127.0.0.11, for the port unreachables.
    icmp: Arc<OwnedFd>,
    at: SocketAddrV4,
}

/// The datagrams on their way to one session's thread, at most [`QUEUED`], and whether its handle is gone. (Not
/// `std::sync::mpsc`: it costs the agent about 3 KB more, for three kinds of channel where one queue does.)
#[derive(Default)]
struct Queue {
    held: Mutex<(VecDeque<Vec<u8>>, bool)>,
    ready: Condvar,
}

/// What [`Queue::pop`] gave.
enum Popped {
    Datagram(Vec<u8>),
    Nothing,
    Closed,
}

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, (VecDeque<Vec<u8>>, bool)> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a datagram; past [`QUEUED`] it is dropped, as UDP drops.
    fn push(&self, datagram: &[u8]) {
        let mut held = self.lock();
        if held.0.len() < QUEUED {
            held.0.push_back(datagram.to_vec());
            self.ready.notify_one();
        }
    }

    /// The session is over for the socket's thread: its thread ends at its next look.
    fn close(&self) {
        self.lock().1 = true;
        self.ready.notify_one();
    }

    /// The next datagram, waiting up to `wait`.
    fn pop(&self, wait: Duration) -> Popped {
        let held = self.lock();
        let (mut held, _) = self
            .ready
            .wait_timeout_while(held, wait, |h| h.0.is_empty() && !h.1)
            .unwrap_or_else(PoisonError::into_inner);
        match held.0.pop_front() {
            _ if held.1 => Popped::Closed,
            Some(datagram) => Popped::Datagram(datagram),
            None => Popped::Nothing,
        }
    }
}

/// The socket's handle on one session; dropping it ends the session.
struct Handle {
    queue: Arc<Queue>,
    state: Arc<AtomicU8>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.queue.close();
    }
}

/// What a session sends back through.
struct Back {
    socket: UdpSocket,
    icmp: Arc<OwnedFd>,
    at: SocketAddrV4,
}

impl Road {
    /// Opens the listener and the ICMP socket in the calling thread's namespace (a container's); `None` if either
    /// cannot be had, and then there is no rule for UDP and it goes as before.
    pub(in crate::linux::net) fn open() -> Option<Self> {
        let socket = UdpSocket::bind((ADDRESS, 0)).ok()?;
        crate::sys::socket_option(socket.as_fd(), libc::SOL_SOCKET, crate::sys::SO_RCVMARK, 1)
            .ok()?;
        let icmp = rustix::net::socket_with(
            AddressFamily::INET,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            Some(ipproto::ICMP),
        )
        .ok()?;
        rustix::net::bind(&icmp, &SocketAddrV4::new(ADDRESS, 0)).ok()?;
        // It only sends: every type is filtered out of what it would be given.
        let _ = crate::sys::socket_option(
            icmp.as_fd(),
            crate::sys::SOL_RAW,
            crate::sys::ICMP_FILTER,
            u32::MAX,
        );
        let port = socket.local_addr().ok()?.port();
        Some(Self {
            socket,
            icmp: Arc::new(icmp),
            at: SocketAddrV4::new(ADDRESS, port),
        })
    }

    /// The listener's port, for the rules.
    pub(in crate::linux::net) fn port(&self) -> u16 {
        self.at.port()
    }

    /// Serves the listener on a thread of its own until `stop` is readable (the DNS server ended).
    pub(in crate::linux::net) fn serve(self, stop: OwnedFd) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("host-udp".into())
            .stack_size(128 * 1024)
            .spawn(move || self.run(&stop))
            .map(|_| ())
    }

    fn run(self, stop: &OwnedFd) {
        let mut table: Table<Handle> = Table::new(udproad::MOST);
        let mut buffer = vec![0u8; 64 * 1024];
        let mut control = [0u8; 64];
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 500_000_000,
        };
        loop {
            let mut fds = [
                PollFd::new(stop, PollFlags::IN),
                PollFd::new(&self.socket, PollFlags::IN),
            ];
            // With no session there is nothing to sweep: no timeout, so an idle container costs no wake-up.
            let timeout = (!table.is_empty()).then_some(&wait);
            if poll(&mut fds, timeout).is_err() {
                continue;
            }
            let [stopped, ready] = fds.map(|fd| !fd.revents().is_empty());
            if stopped {
                return; // The table goes, and with it every session's queue: each session ends.
            }
            if ready
                && let Ok(got) =
                    crate::sys::recv_with_control(self.socket.as_fd(), &mut buffer, &mut control)
            {
                let datagram = buffer.get(..got.length).unwrap_or_default();
                let marked = udproad::mark_of(control.get(..got.control).unwrap_or_default());
                if let (Some(client), Some(to)) = (got.from, marked.and_then(udproad::destination))
                {
                    self.datagram(&mut table, Key { client, to }, datagram);
                }
            }
            sweep(&mut table);
        }
    }

    /// One datagram from the container: to its session, made first if there is none.
    fn datagram(&self, table: &mut Table<Handle>, key: Key, datagram: &[u8]) {
        if datagram.len() > MAX {
            return;
        }
        let now = Instant::now();
        let found = match table.find(&key, now) {
            Found::Live(h) => Some((h.state.load(Ordering::Acquire), Arc::clone(&h.queue))),
            Found::Refused => return,
            Found::New => None,
        };
        match found {
            Some((RUNNING, queue)) => return queue.push(datagram),
            Some((REFUSED, _)) => return table.refuse(&key),
            Some(_) => {
                table.remove(&key);
            }
            None => {}
        }
        let Some(handle) = self.start(key, datagram) else {
            return;
        };
        // At the bound the quietest session's handle is dropped here, which ends it.
        drop(table.insert(key, handle, now));
    }

    /// A new session's thread, with its first datagram queued; `None` past the agent's bound.
    fn start(&self, key: Key, first: &[u8]) -> Option<Handle> {
        if LIVE.fetch_add(1, Ordering::SeqCst) >= MOST {
            LIVE.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        let back = self.socket.try_clone().ok().map(|socket| Back {
            socket,
            icmp: Arc::clone(&self.icmp),
            at: self.at,
        });
        let Some(back) = back else {
            LIVE.fetch_sub(1, Ordering::SeqCst);
            return None;
        };
        let queue = Arc::new(Queue::default());
        queue.push(first);
        let its_queue = Arc::clone(&queue);
        let state = Arc::new(AtomicU8::new(RUNNING));
        let its = Arc::clone(&state);
        let spawned = std::thread::Builder::new()
            .name("host-udp-session".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                session(key, &its_queue, &its, &back);
                LIVE.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            LIVE.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Handle { queue, state })
    }
}

/// Takes ended sessions out of the table, keeps refused ones as refused, and ends what has been quiet.
fn sweep(table: &mut Table<Handle>) {
    let state = |h: &Handle| h.state.load(Ordering::Acquire);
    for key in table.ended(|h| state(h) == REFUSED) {
        table.refuse(&key);
    }
    for key in table.ended(|h| state(h) == ENDED) {
        table.remove(&key);
    }
    // A session ends itself when quiet both ways; this bounds a refused key, and any session whose own clock
    // the container keeps alive by datagrams the session no longer takes.
    drop(table.expire(Instant::now(), udproad::IDLE * 2));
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

/// One session, on its own thread, until it is quiet for the idle time, its handle is dropped, or the helper's side
/// ends.
fn session(key: Key, queue: &Queue, state: &AtomicU8, back: &Back) {
    ASKED.fetch_add(1, Ordering::Relaxed);
    let Some(conn) = super::hostloop::through_helper(&udproad::request(key.to)) else {
        if !SAID_REFUSED.swap(true, Ordering::Relaxed) {
            crate::linux::log(
                "the helper did not carry a container's UDP to the Mac (an older helper has no version 3): \
                 such datagrams are dropped",
            );
        }
        state.store(REFUSED, Ordering::Release);
        return;
    };
    let last = Last(Arc::new(Mutex::new(Instant::now())));
    let Ok(reading) = conn.try_clone() else {
        state.store(ENDED, Ordering::Release);
        return;
    };
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (seen, done) = (last.clone(), &over);
        let up = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || {
                upward(&reading, back, key.client, &seen);
                done.store(true, Ordering::Release);
            });
        if up.is_ok() {
            downward(&conn, queue, (&last, &over));
        }
        conn.close();
    });
    state.store(ENDED, Ordering::Release);
}

/// The container's datagrams to the helper, until the queue's handle is dropped, the helper's side ends or fails,
/// or nothing has passed for the idle time.
fn downward(conn: &Conn, queue: &Queue, (last, over): (&Last, &AtomicBool)) {
    let mut frame = Vec::with_capacity(2 + MAX);
    while !over.load(Ordering::Acquire) {
        match queue.pop(TICK) {
            Popped::Datagram(datagram) => {
                frame.clear();
                if encode(&datagram, &mut frame).is_err() {
                    continue;
                }
                if conn.write_all(&frame).is_err() {
                    return;
                }
                last.touch();
            }
            Popped::Nothing if last.ago() < udproad::IDLE => {}
            Popped::Nothing | Popped::Closed => return,
        }
    }
}

/// The helper's datagrams to the container, from the address it sent to; an empty one is a port unreachable.
fn upward(conn: &Conn, back: &Back, client: SocketAddrV4, last: &Last) {
    let mut decoder = Decoder::new();
    let mut buffer = vec![0u8; 64 * 1024];
    while let Ok(read) = conn.read(&mut buffer) {
        if read == 0 {
            return;
        }
        let whole = decoder.push(buffer.get(..read).unwrap_or_default(), |datagram| {
            last.touch();
            if datagram.is_empty() {
                let refusal = udproad::port_unreachable(client, back.at, 0);
                let to = SocketAddrV4::new(*client.ip(), 0);
                let _ = rustix::net::sendto(&*back.icmp, &refusal, SendFlags::empty(), &to);
            } else {
                let _ = back.socket.send_to(datagram, client);
            }
        });
        if whole.is_err() {
            return;
        }
    }
}

#[cfg(test)]
#[path = "hostloop_udp_tests.rs"]
mod tests;
