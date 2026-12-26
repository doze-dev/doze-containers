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

use std::io::Write;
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
mod early;
mod gone;
mod held;
mod session;

pub(crate) use held::Holds;
use held::{Place, close_cleanly};

static DIALS: AtomicU64 = AtomicU64::new(0);

/// The number of the next dial's ticket.
pub(super) fn next_dial() -> u64 {
    DIALS.fetch_add(1, Ordering::Relaxed)
}

/// A listener could not accept: most often no descriptor is left, and the connection is still there to be accepted, so
/// the next try comes after a moment and not at once.
pub(super) fn accept_failed() {
    std::thread::sleep(std::time::Duration::from_millis(50));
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
/// The most a copy reads at once: its buffer starts at 64 KiB and doubles each time a read fills it, so that a
/// small connection holds little and a bulk one makes few system calls (1 GiB from the VM over NAT, median of
/// 5 and 6: 256 KiB reads 6,885 MB/s, 1 MiB 8,217, 4 MiB 8,672).
const COPY_MOST: usize = 4 << 20;

impl<F: Fs> Engine<F> {
    /// One accepted connection, on a thread of its own: the container is woken if it sleeps (and the VM with
    /// it), the agent connects to the container's port, and bytes go both ways until both directions end. A
    /// `host_port` of 0 is a connection to one of the container's names (`names/web.rs`), not a published port.
    #[allow(clippy::print_stderr)] // WHY: a connection that could not be carried is closed; the daemon's log says why
    pub(super) fn carry(
        self: &Arc<Self>,
        id: &str,
        port: u16,
        host_port: u16,
        client: impl Into<Arc<TcpStream>>,
    ) {
        let (engine, id, client) = (Arc::clone(self), id.to_owned(), client.into());
        let _ = std::thread::Builder::new()
            .name("relay".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                engine.busy();
                // Counted from the accept: a container a connection woke must not go back to sleep before it is reached.
                engine.carrying(&id, 1);
                engine.tell_use(&id);
                let _ = client.set_nodelay(true);
                let carried = engine.relay(&id, port, host_port, &client);
                if let Err(why) = &carried {
                    if why.code != ErrorCode::Cancelled {
                        eprintln!("published port {port} of {id}: {}", why.message);
                    }
                    let _ = client.shutdown(Shutdown::Write);
                }
                engine.carrying(&id, -1);
                engine.touch_service(&id);
                engine.idle();
                if carried.is_err() {
                    held::take_leave(&client);
                }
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
        client: &Arc<TcpStream>,
    ) -> Result<(), Fault> {
        // One use, however often it asks below.
        let came = self.came();
        // One look, no copies: this runs for every connection, and most find the container awake.
        let (cold, alone) = {
            let inner = self.lock();
            let gone = || fault(ErrorCode::NotFound, format!("No such container: {id}"));
            let record = inner.store.containers.get(id).ok_or_else(gone)?;
            (
                record.asleep || inner.agent.is_none(),
                // This connection is the container's only one being carried (it is counted already).
                inner.runtime.get(id).is_none_or(|r| r.carrying <= 1),
            )
        };
        // What a wake this connection causes says woke it: the port on this machine, which is the one a person
        // connected to (a name's connection, `host_port` 0, was to the container's own port).
        let by = super::Trigger::Connection {
            port: if host_port == 0 { port } else { host_port },
        };
        if cold {
            self.because(format!("{} of {}", by.cause(), id.get(..12).unwrap_or(id)));
        }
        let mut place = cold.then(|| self.place(id, port, client)).transpose()?;
        let mut early = match &place {
            Some(place) => {
                let early = self.hold_or_page(id, client, by, came)?;
                if !early.is_empty() {
                    place.has_sent();
                }
                early
            }
            None => Vec::new(),
        };
        self.rouse_since(id, by, came)?;
        let agent = self.agent()?;
        if place.is_none() && self.keeps_waiting(id, port) {
            place = Some(self.place(id, port, client)?);
        }
        let over = || place.as_ref().and_then(Place::over);
        // Its program may not listen on this port yet, whatever started it (a wake, the user, doze's daemon): the
        // connection then waits in the guest for what is left of the container's time to become ready (decision
        // 0014's exception), by the dial port rather than NAT. One that is late is dialled once, and looked at again.
        let hold = self.hold_for(id, port, &|| over().is_some());
        if let Some(why) = over() {
            return Err(held::ended(why, port));
        }
        self.look_again(id);
        // It waits no longer, unless the agent's wait begins.
        if hold == 0 {
            place = None;
        }
        // A Linux host: the container's address is this machine's own bridge. One connection, one copy in this
        // process, no request to the agent (as Docker's userland proxy). One that waits goes by the agent's `dial`
        // below.
        if self.config.hosted
            && hold == 0
            && let Some(server) = self.connect_container(id, port)
        {
            return Self::carry_tcp(client, server, &early);
        }
        // The fast road: the VM's own address, where the agent publishes the same port (its DNAT). One copy, in
        // this process, between two TCP connections; measured 16 times the vsock road's throughput. A connection
        // that waits goes by the agent's waiting `dial`, which connects once the port listens (nothing here dials
        // again), as does any connection to a VM whose address is not known or does not answer.
        if hold == 0 {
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
                return carry_session(client, session, early.len(), (&|| {}, &|| {}));
            }
            // No dial-port connection in time (the helper is slow to make them): NAT whatever the budget.
            if via_vm
                && !nat_first
                && let Some(server) = self.connect_vm(host_port)
            {
                return Self::carry_tcp(client, server, &early);
            }
        }
        self.last_road(&*agent, (id, port), &early, client, (hold, place))
    }

    /// The roads left: a connection that waits, by the dial port, in the guest until the port listens; else the
    /// agent's `dial`, which waits likewise for one and connects once for the rest. A wait lasts `hold` milliseconds
    /// at most, and ends if the container's process does or the client leaves.
    fn last_road(
        &self,
        agent: &dyn crate::agent::Agent,
        (id, port): (&str, u16),
        early: &[u8],
        client: &Arc<TcpStream>,
        (hold, place): (u64, Option<Place<F>>),
    ) -> Result<(), Fault> {
        let through = || {
            if let Some(place) = &place {
                place.let_through();
            }
        };
        let said = |other: Fault| match place.as_ref().and_then(Place::over) {
            Some(why) => held::ended(why, port),
            None => other,
        };
        if hold > 0
            && let Some(session) = agent.dial_port(id, port, early, hold)
        {
            let sent = || {
                if let Some(place) = &place {
                    place.has_sent();
                }
            };
            if !early.is_empty() {
                sent();
            }
            if let Some(place) = &place {
                let conn = session.0.shared();
                let end = move || drop(conn.shutdown(Shutdown::Both));
                place.ends_by(id, Box::new(end));
            }
            return carry_session(client, session, early.len(), (&through, &sent)).map_err(said);
        }
        let ticket = StreamTicket(format!("d-{}-{}", std::process::id(), next_dial()));
        let dial = Op::Dial {
            container: id.to_owned(),
            port,
            address: None,
            stdio: ticket.clone(),
            protocol: None,
            wait_ms: hold,
        };
        let stream = agent.call(dial).and_then(|_| match &place {
            Some(place) => agent.open_held(&ticket, &|stop| {
                let theirs = Arc::clone(client);
                let end = move || {
                    close_cleanly(&theirs);
                    stop();
                };
                place.ends_by(id, Box::new(end));
            }),
            None => agent.open_stream(&ticket),
        });
        through();
        Self::join(stream.map_err(said)?, client, early)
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
        came: super::Came,
    ) -> Result<Vec<u8>, Fault> {
        let (engine, name) = (Arc::clone(self), id.to_owned());
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let _ = std::thread::Builder::new()
            .name("wake".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _ = engine
                    .rouse_since(&name, by, came)
                    .and_then(|()| engine.agent().map(|_| ()));
                flag.store(true, Ordering::Relaxed);
            });
        let threshold = std::time::Duration::from_millis(self.config.waking_page_ms);
        let early = early::sent_meanwhile(client, &done, threshold);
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

    /// A TCP connection to the VM's address at a published port: the agent's DNAT takes it to the container.
    /// One attempt; `None` sends the connection by the `dial` road.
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
        // A write that waits this long looks whether the client is still there. Once the answer has ended that can no
        // longer be told, and the upload goes on for as long as the server takes it.
        server.set_write_timeout(Some(gone::LOOK)).map_err(io)?;
        let answered = Arc::new(AtomicBool::new(false));
        let (mut up_to, up_from, over) = (
            server.try_clone().map_err(io)?,
            client.try_clone().map_err(io)?,
            Arc::clone(&answered),
        );
        if !early.is_empty() {
            up_to.write_all(early).map_err(io)?;
        }
        let up = std::thread::Builder::new()
            .name("relay-up".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let still = || over.load(Ordering::Relaxed) || !gone::gone(&up_from);
                if carry_one_way(&up_from, &up_to, &still) {
                    drop(up_to.shutdown(Shutdown::Write));
                } else {
                    // Both ways: what waits for the server's answer waits for nobody.
                    drop(up_to.shutdown(Shutdown::Both));
                }
            });
        let to_client = client.try_clone().map_err(io)?;
        carry_one_way(&server, &to_client, &|| true);
        answered.store(true, Ordering::Relaxed);
        drop(to_client.shutdown(Shutdown::Write));
        if let Ok(up) = up {
            let _ = up.join();
        }
        Ok(())
    }

    /// The two directions of one carried connection, until both have ended.
    fn join(
        stream: Box<dyn crate::agent::Duplex>,
        client: &TcpStream,
        early: &[u8],
    ) -> Result<(), Fault> {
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
                copy(from_client, to_guest, &|| true);
                closer.close_write();
            });
        let to_client = client.try_clone().map_err(io)?;
        copy(stream, &to_client, &|| true);
        drop(to_client.shutdown(Shutdown::Write));
        if let Ok(up) = up {
            let _ = up.join();
        }
        Ok(())
    }
}
