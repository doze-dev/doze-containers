//! Published ports on the Mac: a listener for each binding, and each accepted connection carried to the
//! container by one of three roads:
//!
//! - **the dial port** (vsock, `handover.rs`): a session on a connection the helper handed over, used again
//!   after each whole session; no request to the agent per connection. Many short connections and the first
//!   byte go best this way; bulk is capped near 1.2 GB/s by the framework's vsock device;
//! - **NAT** (TCP to the VM's address, where the agent's DNAT publishes the port): bulk goes best this way
//!   (8.5 GB/s), but each connection is a state in the Mac's packet filter, so it has a budget (`ports/budget.rs`);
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

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::{Engine, fault};
use budget::{budget, nat_first};
use copy::{carry_one_way, copy};
use session::{carry_session, ready};

mod budget;
mod copy;
mod session;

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

/// Whether a container started so lately that its program may not listen yet: within [`WAKE_PATIENCE`] of its start.
/// Its connections wait for the port as a woken container's do (decision 0014's exception), by the dial port rather
/// than NAT for that while. A start that is not a wake counts too: a stack's container is started by doze's daemon
/// when the stack wakes it, and its first connection, dialled once, was refused and closed (502 at the front door,
/// 9 Dec). Nothing says when the program first listened: a dial-port session is handed back before the guest has
/// connected, so the daemon's readiness probe, which connects right after the start, could not be what marks it.
fn fresh(runtime: Option<&super::inner::Runtime>) -> bool {
    runtime.is_some_and(|r| r.started.is_some_and(|at| at.elapsed() < WAKE_PATIENCE))
}

impl<F: Fs> Engine<F> {
    /// One accepted connection, on a thread of its own: the container is woken if it sleeps (and the VM with
    /// it), the agent connects to the container's port, and bytes go both ways until both directions end. A
    /// `host_port` of 0 is a connection to one of the container's names (`names/web.rs`), not a published port.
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
                engine.tell_use(&id);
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
        // One look, no copies: this runs for every connection, and most find the container awake. `woke`: it was
        // asleep, or started so lately that its program may not listen yet ([`fresh`]); either way the connection waits.
        let (woke, cold, known, alone) = {
            let inner = self.lock();
            let asleep = inner.store.containers.get(id).map(|c| c.asleep);
            (
                asleep == Some(true) || fresh(inner.runtime.get(id)),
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
        // What a wake this connection causes says woke it: the port on this machine, which is the one a person
        // connected to (a name's connection, `host_port` 0, was to the container's own port).
        let by = super::Trigger::Connection {
            port: if host_port == 0 { port } else { host_port },
        };
        if cold {
            self.because(format!("{} of {}", by.cause(), id.get(..12).unwrap_or(id)));
        }
        let mut early = if cold {
            self.hold_or_page(id, client, by)?
        } else {
            Vec::new()
        };
        self.rouse(id, by)?;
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
            // A name's connection (`host_port` 0) has no published port for the VM's DNAT to take.
            let via_vm = self.config.relay_via_vm && host_port != 0;
            let nat_first = via_vm && nat_first(alone);
            if nat_first && let Some(server) = self.connect_vm(host_port) {
                return Self::carry_tcp(client, server, &early);
            }
            // What the client has sent already goes with the session's line, in one write.
            early.extend_from_slice(&ready(client));
            if let Some(session) = agent.dial_port(id, port, &early, 0) {
                return carry_session(client, session, &[]);
            }
            // No dial-port connection in time (the helper is slow to make them): NAT whatever the budget.
            if via_vm
                && !nat_first
                && let Some(server) = self.connect_vm(host_port)
            {
                return Self::carry_tcp(client, server, &early);
            }
        }
        self.last_road(&*agent, (id, port), &early, client, woke)
    }

    /// The roads left: a woken (or freshly started) container by the dial port, waiting in the guest until the port
    /// listens; else the agent's `dial`, which waits likewise for one and connects once for the rest.
    fn last_road(
        &self,
        agent: &dyn crate::agent::Agent,
        (id, port): (&str, u16),
        early: &[u8],
        client: &TcpStream,
        woke: bool,
    ) -> Result<(), Fault> {
        let patience = u64::try_from(WAKE_PATIENCE.as_millis()).unwrap_or(30_000);
        if woke && let Some(session) = agent.dial_port(id, port, early, patience) {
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
        self.join(agent, &ticket, client, early)
    }

    /// While a sleeping container (and perhaps the VM) wakes: the wake runs on a thread of its own and the
    /// client's first bytes are read meanwhile. A wake that ends within the threshold changes nothing: the bytes
    /// are returned to be carried first. Past the threshold, a request that is plainly a browser's (`GET` with
    /// `Accept: text/html`) is answered with the waking page, which refreshes itself, and the connection is
    /// closed; anything else is held, untouched, until the service is there.
    fn hold_or_page(
        self: &Arc<Self>,
        id: &str,
        client: &TcpStream,
        by: super::Trigger,
    ) -> Result<Vec<u8>, Fault> {
        let (engine, name) = (Arc::clone(self), id.to_owned());
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let _ = std::thread::Builder::new()
            .name("wake".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _ = engine
                    .rouse(&name, by)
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
