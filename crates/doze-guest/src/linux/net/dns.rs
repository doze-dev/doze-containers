//! The DNS server every container on a user-defined network has at 127.0.0.11, port 53, UDP and TCP.
//!
//! The two listening sockets are opened by a thread that joins the container's network namespace for that
//! and ends; they are served by threads of the agent, which are in the agent's namespace. No process runs in
//! the container. As under Docker the sockets are on ports the kernel picks, and two rules in the container's
//! own namespace move what is addressed to 127.0.0.11:53 to them, so that port 53 stays free for a DNS server
//! the container may run itself (dnsmasq, CoreDNS, Pi-hole bind every address). The first version listened
//! on port 53 itself, and such a server could not start.
//!
//! What to answer is `doze_runspec::net::answer`; this is the loop around it.
//!
//! **Passing on.** A question the view does not answer goes to the view's upstream resolvers (or, when it
//! names none, the resolvers DHCP gave the VM), each tried in order for 4 s, as Moby does. Each forward has a
//! socket of its own in the AGENT's namespace, connected to the resolver (so the kernel takes replies from
//! that address and port only), with a source port the kernel picks at random and a query id picked at
//! random here; a reply is matched on that id and given back to the client under the client's own id. A
//! container cannot see or reach those sockets. At most [`MAX_IN_FLIGHT`] forwards are open per container;
//! past that, and when every resolver has failed, the client gets SERVFAIL at once.
//!
//! **A new view** replaces the old between two questions. A forward on its way is finished as it was asked.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use doze_runspec::net::{
    DnsView, MAX_TCP, MAX_UDP, Query, Rcode, TTL, answer, build_response, error_response,
    parse_query, reply_for,
};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::time::Timespec;

use super::inside;
use crate::linux::uplink;
use crate::nft::{Action, Chain, Family, Hook, Match, Rule, Ruleset};

/// The address Docker's embedded server has in every container.
const ADDRESS: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 11);
/// How long one upstream resolver is waited for (Moby's `extIOTimeout`).
const UPSTREAM_WAIT: Duration = Duration::from_secs(4);
/// The most forwards on their way at once, per container.
pub(crate) const MAX_IN_FLIGHT: usize = 100;
/// The most TCP clients served at once, per container.
const MAX_TCP_CLIENTS: usize = 16;

struct Shared {
    view: RwLock<Arc<DnsView>>,
    uplink: uplink::Shared,
    turn: AtomicUsize,
    tcp_clients: AtomicUsize,
}

impl Shared {
    fn view(&self) -> Arc<DnsView> {
        self.view
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The resolvers to ask, in order.
    fn upstream(&self, view: &DnsView) -> Vec<IpAddr> {
        if !view.upstream.is_empty() {
            return view.upstream.clone();
        }
        let state = self.uplink.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .lease
            .as_ref()
            .map(|lease| lease.dns.iter().copied().map(IpAddr::from).collect())
            .unwrap_or_default()
    }

    /// The answer to a packet if the view has one (an error response for a packet that is not a question),
    /// or the question, to be passed on.
    fn decide(&self, packet: &[u8], limit: usize) -> Result<Vec<u8>, (Query, Arc<DnsView>)> {
        let query = match parse_query(packet) {
            Ok(query) => query,
            Err(malformed) => return Ok(error_response(malformed, Rcode::FormErr)),
        };
        let view = self.view();
        let turn = self.turn.fetch_add(1, Ordering::Relaxed);
        match reply_for(&answer(&view, &query.question(), turn), TTL) {
            Some((rcode, records)) => Ok(build_response(&query, rcode, &records, limit)),
            None => Err((query, view)),
        }
    }
}

/// A running server. Dropping it stops its threads and closes its sockets.
pub(crate) struct Server {
    shared: Arc<Shared>,
    /// The writing end of a pipe the threads watch: when it closes, they end.
    _stop: OwnedFd,
}

/// Opens the server's two sockets in the calling thread's namespace (a container's). As under Docker they
/// are on ports the kernel picks, and two address-translation rules in the container's own namespace send
/// what the container addresses to 127.0.0.11:53 there; replies come back as from port 53 (the kernel undoes
/// the translation). Port 53 itself stays free, so a container may run a DNS server of its own on every
/// address. If the rules cannot be made, the sockets are on port 53 itself, which answers the same and takes
/// the port.
fn open_sockets() -> io::Result<(UdpSocket, TcpListener)> {
    let any = SocketAddr::new(ADDRESS.into(), 0);
    let (udp, tcp) = (UdpSocket::bind(any)?, TcpListener::bind(any)?);
    let rule = |l4: u8, port: u16| Rule {
        matches: vec![
            Match::Family(Family::V4),
            Match::L4(l4),
            Match::Daddr(ADDRESS.into()),
            Match::Dport(53),
        ],
        action: Action::Dnat(ADDRESS.into(), port),
    };
    let rules = vec![
        rule(17, udp.local_addr()?.port()),
        rule(6, tcp.local_addr()?.port()),
    ];
    let chain = Chain {
        name: "dns",
        nat: true,
        hook: Hook::Output,
        priority: -100,
        accept: true,
        rules,
    };
    // In the container's own network namespace, so the VM's table name is no other program's.
    let ruleset = Ruleset {
        table: crate::nft::TABLE,
        ipv4_only: false,
        uplink: String::new(),
        sets: Vec::new(),
        chains: vec![chain],
        isolated_bridges: Vec::new(),
        routes: Vec::new(),
    };
    match crate::linux::nftsend::apply(&crate::nft::batch(&ruleset, 1)) {
        Ok(()) => Ok((udp, tcp)),
        Err(_) => {
            let at = SocketAddr::new(ADDRESS.into(), 53);
            Ok((UdpSocket::bind(at)?, TcpListener::bind(at)?))
        }
    }
}

fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty());
    u16::from_ne_bytes(bytes)
}

impl Server {
    /// Opens 127.0.0.11:53 (UDP and TCP) inside `netns` and serves `view` there.
    pub(crate) fn start(
        netns: BorrowedFd<'_>,
        view: DnsView,
        uplink: uplink::Shared,
    ) -> io::Result<Self> {
        let (udp, tcp) = inside(netns, open_sockets)?;
        let (stop_read, stop_write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        let shared = Arc::new(Shared {
            view: RwLock::new(Arc::new(view)),
            uplink,
            turn: AtomicUsize::new(usize::from(random_u16())),
            tcp_clients: AtomicUsize::new(0),
        });
        let stop_tcp = stop_read.try_clone()?;
        let (for_udp, for_tcp) = (shared.clone(), shared.clone());
        let name = |kind: &str| std::thread::Builder::new().name(format!("dns-{kind}"));
        name("udp").spawn(move || {
            Udp {
                socket: udp,
                shared: for_udp,
                in_flight: Vec::new(),
            }
            .serve(&stop_read)
        })?;
        name("tcp").spawn(move || serve_tcp(&tcp, &for_tcp, &stop_tcp))?;
        Ok(Self {
            shared,
            _stop: stop_write,
        })
    }

    /// Answers from `view` from the next question on.
    pub(crate) fn replace(&self, view: DnsView) {
        *self
            .shared
            .view
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(view);
    }
}

/// A question on its way to a resolver.
struct Forward {
    socket: UdpSocket,
    client: SocketAddr,
    query: Query,
    /// The id it was sent under, which the reply must carry.
    sent_id: u16,
    packet: Vec<u8>,
    /// The resolvers not tried yet.
    rest: Vec<IpAddr>,
    deadline: Instant,
}

impl Forward {
    /// Sends the question to the next resolver, from a new socket and under a new id. `false` when there is
    /// no resolver left to ask.
    fn send(&mut self) -> bool {
        while !self.rest.is_empty() {
            let resolver = self.rest.remove(0);
            let local: SocketAddr = if resolver.is_ipv4() {
                (Ipv4Addr::UNSPECIFIED, 0).into()
            } else {
                (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
            };
            self.sent_id = random_u16();
            if let Some(id) = self.packet.get_mut(..2) {
                id.copy_from_slice(&self.sent_id.to_be_bytes());
            }
            let sent = UdpSocket::bind(local).and_then(|socket| {
                socket.connect((resolver, 53))?;
                socket.send(&self.packet)?;
                Ok(socket)
            });
            if let Ok(socket) = sent {
                self.socket = socket;
                self.deadline = Instant::now() + UPSTREAM_WAIT;
                return true;
            }
        }
        false
    }
}

struct Udp {
    socket: UdpSocket,
    shared: Arc<Shared>,
    in_flight: Vec<Forward>,
}

impl Udp {
    fn fail(&self, forward: &Forward) {
        let _ = self.socket.send_to(
            &build_response(&forward.query, Rcode::ServFail, &[], MAX_UDP),
            forward.client,
        );
    }

    fn question(&mut self, packet: &[u8], client: SocketAddr) {
        // A packet marked as a response is not a question, whatever else it says, and gets no reply at all:
        // answering answers is how two servers are made to talk for ever.
        if packet.get(2).is_some_and(|flags| flags & 0x80 != 0) {
            return;
        }
        let (query, view) = match self.shared.decide(packet, MAX_UDP) {
            Ok(response) => {
                let _ = self.socket.send_to(&response, client);
                return;
            }
            Err(pass_on) => pass_on,
        };
        let Ok(socket) = self.socket.try_clone() else {
            return;
        };
        let mut forward = Forward {
            socket,
            client,
            query,
            sent_id: 0,
            packet: packet.to_vec(),
            rest: self.shared.upstream(&view),
            deadline: Instant::now(),
        };
        if self.in_flight.len() < MAX_IN_FLIGHT && forward.send() {
            self.in_flight.push(forward);
        } else {
            self.fail(&forward);
        }
    }

    /// A reply arrived for forward `at`: if it carries the id that was sent, it goes to the client under the
    /// client's id. Anything else is not an answer to this question and is dropped.
    fn reply(&mut self, at: usize) {
        let mut buffer = [0u8; 4096];
        let Some(forward) = self.in_flight.get(at) else {
            return;
        };
        let Ok(read) = forward.socket.recv(&mut buffer) else {
            return;
        };
        let Some(reply) = buffer.get_mut(..read) else {
            return;
        };
        let matches = reply
            .get(..2)
            .is_some_and(|id| id == forward.sent_id.to_be_bytes());
        if !matches {
            return;
        }
        if let Some(id) = reply.get_mut(..2) {
            id.copy_from_slice(&forward.query.id.to_be_bytes());
        }
        let _ = self.socket.send_to(reply, forward.client);
        self.in_flight.swap_remove(at);
    }

    /// Forwards whose resolver did not answer in time try the next one, or fail.
    fn expire(&mut self) {
        let now = Instant::now();
        let mut at = 0;
        while let Some(forward) = self.in_flight.get_mut(at) {
            if forward.deadline > now || forward.send() {
                at += 1;
            } else {
                let failed = self.in_flight.swap_remove(at);
                self.fail(&failed);
            }
        }
    }

    fn serve(mut self, stop: &OwnedFd) {
        let mut buffer = [0u8; 4096];
        loop {
            let nearest = self.in_flight.iter().map(|f| f.deadline).min();
            let wait = nearest
                .map(|at| at.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            let timeout = wait.map(|w| Timespec {
                tv_sec: i64::try_from(w.as_secs()).unwrap_or(4),
                tv_nsec: i64::from(w.subsec_nanos()),
            });
            let ready: Vec<bool> = {
                let mut fds = vec![
                    PollFd::new(stop, PollFlags::IN),
                    PollFd::new(&self.socket, PollFlags::IN),
                ];
                fds.extend(
                    self.in_flight
                        .iter()
                        .map(|f| PollFd::from_borrowed_fd(f.socket.as_fd(), PollFlags::IN)),
                );
                if poll(&mut fds, timeout.as_ref()).is_err() {
                    continue;
                }
                fds.iter().map(|fd| !fd.revents().is_empty()).collect()
            };
            if ready.first() == Some(&true) {
                return;
            }
            // From the last forward to the first: answering one removes it and moves the last into its place.
            for at in (0..self.in_flight.len()).rev() {
                if ready.get(at + 2) == Some(&true) {
                    self.reply(at);
                }
            }
            if ready.get(1) == Some(&true)
                && let Ok((read, client)) = self.socket.recv_from(&mut buffer)
            {
                let packet = buffer.get(..read).unwrap_or_default().to_vec();
                self.question(&packet, client);
            }
            self.expire();
        }
    }
}

fn read_message(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut length = [0u8; 2];
    stream.read_exact(&mut length)?;
    let mut packet = vec![0u8; usize::from(u16::from_be_bytes(length))];
    stream.read_exact(&mut packet)?;
    Ok(packet)
}

fn write_message(stream: &mut TcpStream, packet: &[u8]) -> io::Result<()> {
    let length = u16::try_from(packet.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    let mut framed = length.to_be_bytes().to_vec();
    framed.extend_from_slice(packet);
    stream.write_all(&framed)
}

/// Asks the resolvers over TCP, each for 4 s, under a random id; `None` when none answered.
fn ask_tcp(packet: &[u8], resolvers: &[IpAddr]) -> Option<Vec<u8>> {
    for resolver in resolvers {
        let sent_id = random_u16().to_be_bytes();
        let mut ours = packet.to_vec();
        ours.get_mut(..2)?.copy_from_slice(&sent_id);
        let asked = TcpStream::connect_timeout(&SocketAddr::new(*resolver, 53), UPSTREAM_WAIT)
            .and_then(|mut stream| {
                stream.set_read_timeout(Some(UPSTREAM_WAIT))?;
                stream.set_write_timeout(Some(UPSTREAM_WAIT))?;
                write_message(&mut stream, &ours)?;
                read_message(&mut stream)
            });
        if let Ok(mut reply) = asked
            && reply.get(..2) == Some(&sent_id[..])
        {
            reply.get_mut(..2)?.copy_from_slice(packet.get(..2)?);
            return Some(reply);
        }
    }
    None
}

fn tcp_client(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    while let Ok(packet) = read_message(&mut stream) {
        let response = match shared.decide(&packet, MAX_TCP) {
            Ok(response) => response,
            Err((query, view)) => ask_tcp(&packet, &shared.upstream(&view))
                .unwrap_or_else(|| build_response(&query, Rcode::ServFail, &[], MAX_TCP)),
        };
        if write_message(&mut stream, &response).is_err() {
            break;
        }
    }
}

fn serve_tcp(listener: &TcpListener, shared: &Arc<Shared>, stop: &OwnedFd) {
    loop {
        let mut fds = [
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(listener, PollFlags::IN),
        ];
        if poll(&mut fds, None).is_err() {
            continue;
        }
        if fds.first().is_some_and(|fd| !fd.revents().is_empty()) {
            return;
        }
        let Ok((stream, _)) = listener.accept() else {
            continue;
        };
        if shared.tcp_clients.fetch_add(1, Ordering::SeqCst) >= MAX_TCP_CLIENTS {
            shared.tcp_clients.fetch_sub(1, Ordering::SeqCst);
            continue; // Dropped: the client sees the connection close and asks again.
        }
        let shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("dns-tcp-client".into())
            .spawn(move || {
                tcp_client(stream, &shared);
                shared.tcp_clients.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            // The closure was dropped with its count taken; give it back.
        }
    }
}
