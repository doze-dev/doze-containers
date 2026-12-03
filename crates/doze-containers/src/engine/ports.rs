//! Published ports on the Mac: a listener for each binding, and each accepted connection carried to the
//! container by one of three roads:
//!
//! - **the dial port** (vsock, `handover.rs`): a session on a connection the helper handed over, used again
//!   after each whole session; no request to the agent per connection. Many short connections and the first
//!   byte go best this way; bulk is capped near 1.2 GB/s by the framework's vsock device;
//! - **NAT** (TCP to the VM's address, where the agent's DNAT publishes the port): bulk goes best this way
//!   (8.5 GB/s), but each connection is a state in the Mac's packet filter, so it has a budget (`Road`);
//! - **`dial`** (a request, then a stream connection): an agent or helper without the dial port.
//!
//! No address of the guest has to be reachable from the Mac: without NAT, everything goes by vsock.
//!
//! A listener lives for as long as its container is `running` to its clients, which includes while it sleeps:
//! a connection then wakes the VM and the container first, and is carried once they are up. Nothing on that path
//! has a timeout followed by a retry: the wake either works or the connection is closed.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use std::os::unix::net::UnixStream;

use doze_containers_proto::frames::{Deframer, header, push_frame};
use doze_containers_proto::guest::{DIAL_CONNECTED, Frame, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::{Engine, fault};
use crate::handover::Handed;

static DIALS: AtomicU64 = AtomicU64::new(0);

/// The number of the next dial's ticket.
pub(super) fn next_dial() -> u64 {
    DIALS.fetch_add(1, Ordering::Relaxed)
}

/// What a browser is shown while a service wakes: it asks again by itself in a second.
const WAKING_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"1\"><title>Waking</title><style>body{font:16px system-ui;margin:20vh auto;max-width:28em;text-align:center;color:#444}</style></head><body><p>Doze is waking this service.</p><p>This page refreshes by itself.</p></body></html>";

/// Whether the first bytes of a connection are plainly a browser asking for a page: a `GET` whose head is whole
/// and says `Accept: text/html`.
fn is_browser(first: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(first) else {
        return false;
    };
    let Some((head, _)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let mut lines = head.split("\r\n");
    let get = lines
        .next()
        .is_some_and(|l| l.starts_with("GET ") && l.contains(" HTTP/1."));
    get && lines.any(|l| {
        l.split_once(':')
            .is_some_and(|(n, v)| n.eq_ignore_ascii_case("accept") && v.contains("text/html"))
    })
}
/// How long a connection that woke its container waits for the program in it to listen.
const WAKE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

/// The most a copy reads at once: its buffer starts at 64 KiB and doubles each time a read fills it, so that a
/// small connection holds little and a bulk one makes few system calls (1 GiB from the VM over NAT, median of
/// 5 and 6: 256 KiB reads 6,885 MB/s, 1 MiB 8,217, 4 MiB 8,672).
const COPY_MOST: usize = 4 << 20;

/// Which road a connection to an awake container takes first.
///
/// Every connection over the VM's NAT network is a state in the Mac's packet filter, which holds at most
/// 10,000 for the whole Mac and keeps each about 30 s after the connection closes (10 s after a reset); when
/// it is full the Mac drops new connections' first packets, ours and everybody's (measured: the 9,957th
/// connection in 3 s failed, and connections went through again 30 s later; NOTES, "1 Dec"). The NAT road is
/// the faster one for bulk (8.7 GB/s against vsock's 1.1), the dial port's sessions for many short connections
/// (10,900 a second against 10,100) and the first byte; so NAT is given a budget, a burst then a rate, and the
/// rest go by the dial port. `DOZE_PORTS_ROAD=nat` (NAT first always, as before) or `vsock` (never NAT while the
/// dial port is there) for measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Road {
    Budget,
    Nat,
    Vsock,
}

fn road() -> Road {
    match std::env::var("DOZE_PORTS_ROAD").as_deref() {
        Ok("nat") => Road::Nat,
        Ok("vsock") => Road::Vsock,
        _ => Road::Budget,
    }
}

/// Connections the NAT road may take at once after a quiet time.
const NAT_BURST: f64 = 512.0;
/// And a second after that: with ~30 s per state, about 1,500 states at most (3,400 if a state were kept 90 s).
const NAT_RATE: f64 = 32.0;
/// After two NAT connections in a row got no answer (the filter is full, or the VM's network is cut off), how
/// long nothing goes by NAT.
const NAT_PAUSE: std::time::Duration = std::time::Duration::from_secs(10);

/// The NAT road's budget: a token bucket, and a pause after two connections in a row that were not answered.
#[derive(Debug)]
struct Budget {
    tokens: f64,
    at: std::time::Instant,
    paused_until: Option<std::time::Instant>,
    unanswered: u32,
}

impl Budget {
    fn new(now: std::time::Instant) -> Self {
        Self {
            tokens: NAT_BURST,
            at: now,
            paused_until: None,
            unanswered: 0,
        }
    }

    /// Whether one more connection may go by NAT now (and if so it is counted).
    fn take(&mut self, now: std::time::Instant) -> bool {
        if self.paused_until.is_some_and(|until| now < until) {
            return false;
        }
        let gained = now.saturating_duration_since(self.at).as_secs_f64() * NAT_RATE;
        self.tokens = (self.tokens + gained).min(NAT_BURST);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// A NAT connection got no answer: the second in a row pauses the NAT road (one may be a lost packet).
    fn unanswered(&mut self, now: std::time::Instant) {
        self.unanswered += 1;
        if self.unanswered >= 2 {
            self.unanswered = 0;
            self.paused_until = Some(now + NAT_PAUSE);
        }
    }

    /// A NAT connection was answered.
    fn answered(&mut self) {
        self.unanswered = 0;
    }
}

static BUDGET: std::sync::Mutex<Option<Budget>> = std::sync::Mutex::new(None);

fn budget(act: impl FnOnce(&mut Budget, std::time::Instant) -> bool) -> bool {
    let now = std::time::Instant::now();
    let mut held = BUDGET
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    act(held.get_or_insert_with(|| Budget::new(now)), now)
}

/// Whether a connection to an awake container tries the NAT road first. Many connections at once are what the
/// dial port is best at, and they would spend the NAT budget that a lone one (a download, say) needs: NAT only
/// for a connection the container has alone.
fn nat_first(alone: bool) -> bool {
    match road() {
        Road::Nat => true,
        Road::Vsock => false,
        Road::Budget => alone && budget(Budget::take),
    }
}

/// A read, tried again when a signal cut it short (that is not the connection's end).
fn read_again(from: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match from.read(buffer) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// One direction of a TCP connection carried to another, until it ends (the caller passes the end on). On
/// Linux by `splice(2)` through a pipe: the bytes go from one socket's buffers to the other's inside the kernel,
/// never through this process (a published port on a Linux host is a relay between two TCP connections of the
/// same machine, and a copy through user space halved its throughput: h2h section 4, 1 Dec). Elsewhere, or if
/// the kernel will not splice these, by `read` and `write`.
fn carry_one_way(from: &TcpStream, to: &TcpStream) {
    #[cfg(target_os = "linux")]
    if splice_one_way(from, to).is_ok() {
        return;
    }
    copy(from, to, || {});
}

/// The bytes of `from` into `to` through a pipe of up to 1 MiB, with `splice(2)`, until `from` ends. `Err` before
/// a byte moved means "not here" (the caller copies instead); after, the connection is broken either way.
#[cfg(target_os = "linux")]
fn splice_one_way(from: &TcpStream, to: &TcpStream) -> std::io::Result<()> {
    use rustix::io::Errno;
    use rustix::pipe::{PipeFlags, SpliceFlags, fcntl_setpipe_size, pipe_with, splice};
    let (out, into) = pipe_with(PipeFlags::CLOEXEC)?;
    // A larger pipe moves bulk in fewer calls; a host that caps pipes lower keeps the default (64 KiB).
    let _ = fcntl_setpipe_size(&into, COPY_MOST.min(1 << 20));
    let mut moved = false;
    loop {
        let read = match splice(from, None, &into, None, COPY_MOST, SpliceFlags::MOVE) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            // Not a kernel or a socket that splices: copied the old way, if nothing has moved yet.
            Err(e) if !moved => return Err(e.into()),
            Err(_) => return Ok(()),
        };
        moved = true;
        let mut left = read;
        while left > 0 {
            match splice(&out, None, to, None, left, SpliceFlags::MOVE) {
                Ok(0) => return Ok(()),
                Ok(n) => left -= n,
                Err(Errno::INTR) => {}
                // The other side went away: what is in the pipe is lost with it, as with a write.
                Err(_) => return Ok(()),
            }
        }
    }
}

/// Copies one direction until it ends, and passes the end on as a half-close.
fn copy(mut from: impl Read, mut to: impl Write, done: impl FnOnce()) {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match read_again(&mut from, &mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(chunk.get(..n).unwrap_or_default()).is_err() {
                    break;
                }
                if n == chunk.len() && chunk.len() < COPY_MOST {
                    chunk.resize(chunk.len() * 2, 0);
                }
            }
        }
    }
    done();
}

impl<F: Fs> Engine<F> {
    /// One accepted connection, on a thread of its own: the container is woken if it sleeps (and the VM with
    /// it), the agent connects to the container's port, and bytes go both ways until both directions end.
    #[allow(clippy::print_stderr)] // WHY: a connection that could not be carried is closed; the daemon's log says why
    pub(super) fn carry(self: &Arc<Self>, id: &str, port: u16, host_port: u16, client: TcpStream) {
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let _ = std::thread::Builder::new()
            .name("relay".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                engine.busy();
                // Counted from the accept: a container a connection woke must not go back to sleep before it is reached.
                engine.carrying(&id, 1);
                let _ = client.set_nodelay(true);
                match engine.relay(&id, port, host_port, &client) {
                    Ok(()) => {}
                    Err(why) if why.code == ErrorCode::Cancelled => {}
                    Err(why) => {
                        eprintln!("published port {port} of {id}: {}", why.message);
                        let _ = client.shutdown(Shutdown::Both);
                    }
                }
                engine.carrying(&id, -1);
                engine.touch_service(&id);
                engine.idle();
            });
    }

    /// Counts a connection being carried to a container: it does not sleep under one.
    fn carrying(&self, id: &str, by: i32) {
        if let Some(runtime) = self.lock().runtime.get_mut(id) {
            runtime.carrying = runtime.carrying.saturating_add_signed(by);
        }
    }

    fn relay(
        self: &Arc<Self>,
        id: &str,
        port: u16,
        host_port: u16,
        client: &TcpStream,
    ) -> Result<(), Fault> {
        // One look, no copies: this runs for every connection, and most find the container awake.
        let (woke, cold, known, alone) = {
            let inner = self.lock();
            let asleep = inner.store.containers.get(id).map(|c| c.asleep);
            (
                asleep == Some(true),
                asleep == Some(true) || inner.agent.is_none(),
                asleep.is_some(),
                // This connection is the container's only one being carried (it is counted already).
                inner.runtime.get(id).is_none_or(|r| r.carrying <= 1),
            )
        };
        if !known {
            return Err(fault(
                ErrorCode::NotFound,
                format!("No such container: {id}"),
            ));
        }
        if cold {
            self.because(format!(
                "a connection to published port {port} of {}",
                id.get(..12).unwrap_or(id)
            ));
        }
        let mut early = if cold {
            self.hold_or_page(id, client)?
        } else {
            Vec::new()
        };
        self.rouse(id)?;
        let agent = self.agent()?;
        // A Linux host: the container's address is this machine's own bridge. One connection, one copy in this
        // process, no request to the agent (as Docker's userland proxy). A container just woken may not listen
        // yet: that connection goes by the agent's waiting `dial` below.
        if self.config.hosted
            && !woke
            && let Some(server) = self.connect_container(id, port)
        {
            return Self::carry_tcp(client, server, &early);
        }
        // The fast road: the VM's own address, where the agent publishes the same port (its DNAT). One copy, in
        // this process, between two TCP connections; measured 16 times the vsock road's throughput. A container
        // this connection has just woken may not listen yet: that one connection goes by the agent's waiting
        // `dial`, which connects once the port listens (nothing here dials again), as does any connection to a
        // VM whose address is not known or does not answer.
        if !woke {
            // Never by the VM's address when the configuration says not to (the tests' fake VM: its address is
            // no machine's, and a connection to it went out on the Mac's own network).
            let via_vm = self.config.relay_via_vm;
            let nat_first = via_vm && nat_first(alone);
            if nat_first && let Some(server) = self.connect_vm(host_port) {
                return Self::carry_tcp(client, server, &early);
            }
            // What the client has sent already goes with the session's line, in one write.
            early.extend_from_slice(&ready(client));
            if let Some(session) = agent.dial_port(id, port, &early, 0) {
                return carry_session(client, session, &[]);
            }
            // No dial port (an older agent or helper): NAT whatever the budget, as before it.
            if via_vm
                && !nat_first
                && let Some(server) = self.connect_vm(host_port)
            {
                return Self::carry_tcp(client, server, &early);
            }
        }
        // A woken container: the session waits in the guest until the port listens.
        let patience = u64::try_from(WAKE_PATIENCE.as_millis()).unwrap_or(30_000);
        if woke && let Some(session) = agent.dial_port(id, port, &early, patience) {
            return carry_session(client, session, &[]);
        }
        let ticket = StreamTicket(format!("d-{}-{}", std::process::id(), next_dial()));
        agent.call(Op::Dial {
            container: id.to_owned(),
            port,
            address: None,
            stdio: ticket.clone(),
            protocol: None,
            wait_ms: if woke {
                u64::try_from(WAKE_PATIENCE.as_millis()).unwrap_or(30_000)
            } else {
                0
            },
        })?;
        self.join(&*agent, &ticket, client, &early)
    }

    /// While a sleeping container (and perhaps the VM) wakes: the wake runs on a thread of its own and the
    /// client's first bytes are read meanwhile. A wake that ends within the threshold changes nothing: the bytes
    /// are returned to be carried first. Past the threshold, a request that is plainly a browser's (`GET` with
    /// `Accept: text/html`) is answered with the waking page, which refreshes itself, and the connection is
    /// closed; anything else is held, untouched, until the service is there.
    fn hold_or_page(self: &Arc<Self>, id: &str, client: &TcpStream) -> Result<Vec<u8>, Fault> {
        let (engine, name) = (Arc::clone(self), id.to_owned());
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let _ = std::thread::Builder::new()
            .name("wake".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _ = engine
                    .rouse(&name)
                    .and_then(|()| engine.agent().map(|_| ()));
                flag.store(true, Ordering::Relaxed);
            });
        let began = std::time::Instant::now();
        let threshold = std::time::Duration::from_millis(self.config.waking_page_ms);
        let mut early = Vec::new();
        let mut chunk = [0u8; 4096];
        let _ = client.set_read_timeout(Some(std::time::Duration::from_millis(10)));
        let mut reader = client;
        while !done.load(Ordering::Relaxed) && began.elapsed() < threshold {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) if early.len() < 64 * 1024 => {
                    early.extend_from_slice(chunk.get(..n).unwrap_or_default())
                }
                _ => {}
            }
        }
        let _ = client.set_read_timeout(None);
        if !done.load(Ordering::Relaxed) && is_browser(&early) {
            let page = WAKING_PAGE;
            let head = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/html; charset=utf-8\r\nRetry-After: 1\r\nRefresh: 1\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                page.len()
            );
            let mut out = client;
            let _ = out
                .write_all(head.as_bytes())
                .and_then(|()| out.write_all(page.as_bytes()));
            return Err(fault(ErrorCode::Cancelled, "the waking page was served"));
        }
        Ok(early)
    }

    /// A TCP connection to the VM's address at a published port: the agent's DNAT takes it to the container.
    /// One attempt; `None` sends the connection by the `dial` road.
    /// A TCP connection to `port` of the container itself, at its first address that publishes that port (IPv4
    /// first): the road on a Linux host, where containers' bridges are the host's.
    fn connect_container(&self, id: &str, port: u16) -> Option<TcpStream> {
        let address = {
            let inner = self.lock();
            let mut found: Vec<std::net::IpAddr> = inner
                .store
                .net
                .state
                .published
                .iter()
                .filter(|p| {
                    p.container == id
                        && p.container_port == port
                        && p.protocol == doze_runspec::Protocol::Tcp
                })
                .map(|p| p.container_ip)
                .collect();
            found.sort_by_key(|a| !a.is_ipv4());
            found.first().copied()?
        };
        TcpStream::connect_timeout(
            &std::net::SocketAddr::new(address, port),
            std::time::Duration::from_secs(2),
        )
        .ok()
    }

    fn connect_vm(&self, host_port: u16) -> Option<TcpStream> {
        let address = self
            .lock()
            .uplink
            .as_ref()
            .and_then(|u| u.address)
            .map(|a| a.address())?;
        let to = std::net::SocketAddr::new(address, host_port);
        match TcpStream::connect_timeout(&to, std::time::Duration::from_millis(200)) {
            Ok(server) => {
                budget(|b, _| {
                    b.answered();
                    true
                });
                Some(server)
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::TimedOut {
                    budget(|b, now| {
                        b.unanswered(now);
                        true
                    });
                }
                None
            }
        }
    }

    /// Carries a connection over the fast road, both directions at once, with large buffers.
    fn carry_tcp(client: &TcpStream, server: TcpStream, early: &[u8]) -> Result<(), Fault> {
        let io = |e: std::io::Error| fault(ErrorCode::Internal, e.to_string());
        let _ = server.set_nodelay(true);
        let (mut up_to, up_from) = (
            server.try_clone().map_err(io)?,
            client.try_clone().map_err(io)?,
        );
        if !early.is_empty() {
            up_to.write_all(early).map_err(io)?;
        }
        let up = std::thread::Builder::new()
            .name("relay-up".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                carry_one_way(&up_from, &up_to);
                drop(up_to.shutdown(Shutdown::Write));
            });
        let to_client = client.try_clone().map_err(io)?;
        carry_one_way(&server, &to_client);
        drop(to_client.shutdown(Shutdown::Write));
        if let Ok(up) = up {
            let _ = up.join();
        }
        Ok(())
    }

    /// The two directions of one carried connection, until both have ended.
    fn join(
        &self,
        agent: &dyn crate::agent::Agent,
        ticket: &StreamTicket,
        client: &TcpStream,
        early: &[u8],
    ) -> Result<(), Fault> {
        let stream = agent.open_stream(ticket)?;
        // What the client sent while the container was waking goes first.
        if !early.is_empty() {
            stream
                .split()
                .and_then(|mut to| to.write_all(early))
                .map_err(|e| fault(ErrorCode::Internal, e.to_string()))?;
        }
        let io = |e: std::io::Error| fault(ErrorCode::Internal, e.to_string());
        let (to_guest, from_client) =
            (stream.split().map_err(io)?, client.try_clone().map_err(io)?);
        let closer = stream.split().map_err(io)?;
        let up = std::thread::Builder::new()
            .name("relay-up".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                copy(from_client, to_guest, || closer.close_write());
            });
        let to_client = client.try_clone().map_err(io)?;
        copy(stream, &to_client, || {
            drop(to_client.shutdown(Shutdown::Write))
        });
        if let Ok(up) = up {
            let _ = up.join();
        }
        Ok(())
    }
}

/// Carries a connection as a session on the agent's dial port (vsock, no request per connection), both
/// directions at once, each as frames; a session that ended whole is given back for the next connection.
fn carry_session(client: &TcpStream, session: Handed, early: &[u8]) -> Result<(), Fault> {
    let conn = session.stream();
    let (up, down) = std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .name("relay-up".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let whole = frames_up(client, conn, early);
                if !whole {
                    // The client's side failed: the session ends, and the agent's side with it.
                    let _ = conn.shutdown(Shutdown::Both);
                }
                whole
            });
        let Ok(up) = up else {
            return (
                false,
                Err(fault(ErrorCode::Internal, "no thread for a published port")),
            );
        };
        let down = frames_down(conn, client);
        if !matches!(down, Ok(true)) {
            // Refused, or the agent's side ended first: the client's ends too, which ends the other direction.
            let _ = client.shutdown(Shutdown::Both);
        }
        (up.join().unwrap_or(false), down)
    });
    match down {
        Ok(true) if up => session.give_back(),
        Ok(_) => {}
        Err(why) => return Err(why),
    }
    Ok(())
}

/// What the client has sent and is there to be read now, without waiting.
fn ready(client: &TcpStream) -> Vec<u8> {
    let mut chunk = vec![0u8; 64 * 1024];
    match rustix::net::recv(client, &mut chunk, rustix::net::RecvFlags::DONTWAIT) {
        Ok((read, _)) => {
            chunk.truncate(read);
            chunk
        }
        Err(_) => Vec::new(),
    }
}

/// The client's bytes to the agent as frames (what came before the session, `early`, first), and their end as
/// the empty frame. Whether that end was written.
fn frames_up(client: &TcpStream, conn: &UnixStream, early: &[u8]) -> bool {
    let mut out = conn;
    let mut chunk = vec![0u8; 4 + 256 * 1024];
    let mut from = client;
    if !early.is_empty() {
        let mut first = Vec::with_capacity(early.len() + 4);
        push_frame(&mut first, early);
        if out.write_all(&first).is_err() {
            return false;
        }
    }
    loop {
        let read = match read_again(&mut from, chunk.get_mut(4..).unwrap_or_default()) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if let Some(head) = chunk.get_mut(..4) {
            head.copy_from_slice(&header(u32::try_from(read).unwrap_or(0)));
        }
        if out
            .write_all(chunk.get(..4 + read).unwrap_or_default())
            .is_err()
        {
            return false;
        }
        if read == 0 {
            return true;
        }
    }
}

/// The agent's answer, then the container's frames to the client until the end frame, then the client's
/// half-close. `Ok(true)` if the session's direction ended whole; `Err` with the agent's refusal.
#[allow(clippy::print_stderr)] // WHY: a connection cut short by bad frames is closed; the daemon's log says why
fn frames_down(conn: &UnixStream, client: &TcpStream) -> Result<bool, Fault> {
    let mut chunk = vec![0u8; 256 * 1024];
    let mut frames = Deframer::new();
    let (mut from, mut to) = (conn, client);
    let mut answered = false;
    loop {
        let read = match read_again(&mut from, &mut chunk) {
            Ok(0) | Err(_) if !answered => {
                return Err(fault(
                    ErrorCode::Host,
                    "the agent closed the dial-port connection",
                ));
            }
            Ok(0) | Err(_) => return Ok(false),
            Ok(n) => n,
        };
        let mut data = chunk.get(..read).unwrap_or_default();
        if !answered {
            match data.split_first() {
                Some((&DIAL_CONNECTED, rest)) => data = rest,
                _ => return Err(refusal(from, data)),
            }
            answered = true;
        }
        match frames.feed(data, |payload| to.write_all(payload)) {
            Ok(Ok(used)) if frames.ended() => {
                let _ = client.shutdown(Shutdown::Write);
                // Nothing may follow the end before the next session's line.
                return Ok(used == data.len());
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return Ok(false),
            Err(bad) => {
                eprintln!("a published port's connection: {bad}");
                return Ok(false);
            }
        }
    }
}

/// The agent's `err` line, of which `begun` is the start.
fn refusal(mut from: &UnixStream, begun: &[u8]) -> Fault {
    let mut line = begun.to_vec();
    let mut byte = [0u8; 1];
    while !line.contains(&b'\n') && line.len() < 4096 && from.read(&mut byte).is_ok_and(|n| n == 1)
    {
        line.push(byte[0]);
    }
    let end = line.iter().position(|b| *b == b'\n').unwrap_or(line.len());
    match doze_containers_proto::wire::decode::<Frame>(line.get(..end).unwrap_or_default()) {
        Ok(Frame::Err { fault, .. }) => fault,
        _ => fault(
            ErrorCode::Host,
            "the agent's answer on the dial port was not one",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, NAT_BURST, NAT_PAUSE, NAT_RATE, carry_session};
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use doze_containers_proto::frames::{Deframer, push_frame};
    use doze_containers_proto::guest::{DIAL_CONNECTED, Frame, PortDial};
    use doze_containers_proto::wire;

    /// A client connection as the daemon's listener has it, and the client's own end.
    fn client() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
        let at = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let ours = TcpStream::connect(at).unwrap_or_else(|e| panic!("{e}"));
        let (accepted, _) = listener.accept().unwrap_or_else(|e| panic!("{e}"));
        // The client's reads give up after 10 s: a test fails, it does not hang.
        ours.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap_or_else(|e| panic!("{e}"));
        (accepted, ours)
    }

    /// The agent's side of one session, as the protocol says: its line, the engine's frames to their end, then
    /// `answer` (the answer byte and the reply's frames, or a refusal). Gives the line and what the client sent.
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn agent_session(guest: &mut UnixStream, answer: &[u8]) -> (PortDial, Vec<u8>) {
        let mut held = Vec::new();
        let mut byte = [0u8; 1];
        while !held.ends_with(b"\n") {
            guest.read_exact(&mut byte).unwrap();
            held.push(byte[0]);
        }
        let line: PortDial = wire::decode(&held[..held.len() - 1]).unwrap();
        let mut frames = Deframer::new();
        let mut sent = Vec::new();
        let mut chunk = [0u8; 7];
        while !frames.ended() {
            let n = guest.read(&mut chunk).unwrap();
            assert!(n > 0, "the engine's frames ended without their end frame");
            let used = frames
                .feed(&chunk[..n], |p| -> Result<(), ()> {
                    sent.extend_from_slice(p);
                    Ok(())
                })
                .unwrap()
                .unwrap();
            assert_eq!(used, n, "nothing after the end frame before the reply");
        }
        guest
            .write_all(answer)
            .unwrap_or_else(|e| panic!("the engine's end is gone before the answer: {e}"));
        (line, sent)
    }

    fn opening(session: &crate::handover::Handed, port: u16, first: &[u8]) {
        let mut line = wire::encode(&PortDial {
            container: "web".into(),
            port,
            wait_ms: 0,
        })
        .unwrap_or_default();
        if !first.is_empty() {
            push_frame(&mut line, first);
        }
        let _ = session.stream().write_all(&line);
    }

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn a_session_carries_both_ways_ends_with_the_end_frames_and_its_connection_carries_the_next() {
        let dir = std::env::temp_dir().join(format!("dzc-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let helper = crate::handover::fake::helper(&dir, true);
        let handover = crate::handover::Handover::open(&helper.path, 10_242).unwrap();
        let mut guests = Vec::new();
        let mut reply = vec![DIAL_CONNECTED];
        push_frame(&mut reply, b"HTTP/1.0 200 OK\r\n\r\n");
        push_frame(&mut reply, b"hello");
        push_frame(&mut reply, b"");
        for _ in 0..3 {
            let (accepted, mut user) = client();
            let session = handover.take(Duration::from_secs(5)).unwrap();
            // The first bytes go with the line; the rest, and the client's half-close, as frames after it.
            opening(&session, 80, b"GET / HTTP/1.0\r\n");
            user.write_all(b"\r\n").unwrap();
            user.shutdown(Shutdown::Write).unwrap();
            let carried = std::thread::spawn(move || carry_session(&accepted, session, &[]));
            // Whichever guest end it is (the first round's is used again after: it ended whole).
            let mut guest = with_line(&mut guests, &helper.guest);
            let (line, sent) = agent_session(&mut guest, &reply);
            assert_eq!((line.container.as_str(), line.port), ("web", 80));
            assert_eq!(sent, b"GET / HTTP/1.0\r\n\r\n");
            let mut got = Vec::new();
            user.read_to_end(&mut got).unwrap();
            assert_eq!(got, b"HTTP/1.0 200 OK\r\n\r\nhello");
            crate::testkit::joined(carried, "the carried session").unwrap();
        }
        assert!(
            helper.released.try_recv().is_err(),
            "whole sessions keep their connection"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn a_refused_session_is_the_agents_fault_and_its_connection_is_closed() {
        let dir = std::env::temp_dir().join(format!("dzc-refused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let helper = crate::handover::fake::helper(&dir, true);
        let handover = crate::handover::Handover::open(&helper.path, 10_242).unwrap();
        let (accepted, mut user) = client();
        let session = handover.take(Duration::from_secs(5)).unwrap();
        opening(&session, 81, b"");
        user.shutdown(Shutdown::Write).unwrap();
        let carried = std::thread::spawn(move || carry_session(&accepted, session, &[]));
        let refusal = wire::encode(&Frame::Err {
            id: 0,
            fault: doze_containers_proto::Fault::new(
                doze_containers_proto::ErrorCode::NotFound,
                "port 81 of web is not published",
            ),
        })
        .unwrap();
        let mut guests = Vec::new();
        let mut guest = with_line(&mut guests, &helper.guest);
        let (line, _) = agent_session(&mut guest, &refusal);
        assert_eq!(line.port, 81);
        let fault = crate::testkit::joined(carried, "the refused session").unwrap_err();
        assert_eq!(fault.message, "port 81 of web is not published");
        let mut got = Vec::new();
        let _ = user.read_to_end(&mut got);
        assert!(got.is_empty());
        // Not given back: the helper hears that it is done with.
        assert!(helper.released.recv_timeout(Duration::from_secs(5)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The guest end that has a line to read, of those the helper has made (kept in `ends`: a guest end
    /// dropped would close an idle connection of the pool), for up to 5 s.
    fn with_line(
        ends: &mut Vec<UnixStream>,
        more: &std::sync::mpsc::Receiver<UnixStream>,
    ) -> UnixStream {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            while let Ok(end) = more.try_recv() {
                ends.push(end);
            }
            for end in ends.iter() {
                let mut probe = [0u8; 1];
                let _ = end.set_nonblocking(true);
                let ready = matches!(end.peek_ready(&mut probe), Ok(1));
                let _ = end.set_nonblocking(false);
                if ready {
                    let end = end.try_clone().unwrap_or_else(|e| panic!("{e}"));
                    end.set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap_or_else(|e| panic!("{e}"));
                    return end;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no guest end has a line");
    }

    trait PeekReady {
        fn peek_ready(self, buffer: &mut [u8]) -> std::io::Result<usize>;
    }
    impl PeekReady for &UnixStream {
        fn peek_ready(self, buffer: &mut [u8]) -> std::io::Result<usize> {
            rustix::net::recv(self, buffer, rustix::net::RecvFlags::PEEK)
                .map(|(n, _)| n)
                .map_err(std::io::Error::from)
        }
    }

    #[test]
    fn the_nat_road_takes_a_burst_then_a_rate_and_nothing_after_two_unanswered_connections() {
        let start = Instant::now();
        let mut budget = Budget::new(start);
        let burst = (0..10_000).take_while(|_| budget.take(start)).count();
        assert_eq!(burst as f64, NAT_BURST);
        assert!(!budget.take(start));
        // A second later, the rate's worth; never more than the burst however long it was quiet.
        let later = start + Duration::from_secs(1);
        let refilled = (0..10_000).take_while(|_| budget.take(later)).count();
        assert_eq!(refilled as f64, NAT_RATE);
        let quiet = later + Duration::from_secs(3_600);
        assert_eq!(
            (0..10_000).take_while(|_| budget.take(quiet)).count() as f64,
            NAT_BURST
        );
        // A connection that was not answered may be a lost packet; two in a row pause the road, then the budget
        // is there again. An answer in between starts the count again.
        let mut budget = Budget::new(start);
        budget.unanswered(start);
        assert!(budget.take(start));
        budget.answered();
        budget.unanswered(start);
        assert!(budget.take(start));
        budget.unanswered(start);
        assert!(!budget.take(start + NAT_PAUSE - Duration::from_millis(1)));
        assert!(budget.take(start + NAT_PAUSE));
        // At 10,000 connections a second for a minute, the NAT road takes at most the burst and the rate.
        let mut budget = Budget::new(start);
        let nat = (0..600_000u64)
            .filter(|n| budget.take(start + Duration::from_micros(n * 100)))
            .count();
        assert!(nat as f64 <= NAT_BURST + NAT_RATE * 60.0 + 1.0, "{nat}");
    }
}
