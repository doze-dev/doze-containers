//! Published ports on the Mac: a listener for each binding, and each accepted connection carried to the
//! container through the agent's `dial`. No address of the guest has to be reachable from the Mac.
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

/// Copies one direction until it ends, and passes the end on as a half-close.
fn copy(mut from: impl Read, mut to: impl Write, done: impl FnOnce()) {
    let mut chunk = vec![0u8; 256 * 1024];
    loop {
        match from.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(chunk.get(..n).unwrap_or_default()).is_err() {
                    break;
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
        let (woke, cold, known) = {
            let inner = self.lock();
            let asleep = inner.store.containers.get(id).map(|c| c.asleep);
            (
                asleep == Some(true),
                asleep == Some(true) || inner.agent.is_none(),
                asleep.is_some(),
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
        let early = if cold {
            self.hold_or_page(id, client)?
        } else {
            Vec::new()
        };
        self.rouse(id)?;
        let agent = self.agent()?;
        // The fast road: the VM's own address, where the agent publishes the same port (its DNAT). One copy, in
        // this process, between two TCP connections; measured 16 times the vsock road's throughput. The vsock
        // road (`dial`) stays for a VM whose address is not known or does not answer.
        if let Some(server) = self.connect_vm(id, host_port, woke) {
            return Self::carry_tcp(client, server, &early);
        }
        let ticket = StreamTicket(format!("d-{}-{}", std::process::id(), next_dial()));
        let dial = || {
            agent.call(Op::Dial {
                container: id.to_owned(),
                port,
                address: None,
                stdio: ticket.clone(),
                protocol: None,
                // A container this connection has just woken may not listen yet: the agent waits for its port
                // (the answer comes on the stream connection). An agent before `wait_ms` ignores it and answers
                // the one attempt; for it, the loop below dials again every few milliseconds.
                wait_ms: if woke {
                    u64::try_from(WAKE_PATIENCE.as_millis()).unwrap_or(30_000)
                } else {
                    0
                },
            })
        };
        // An agent without the waiting dial: the dial is made again every few milliseconds until the program
        // listens, the container ends, or half a minute passes. A container that was awake is dialled once.
        let begun = std::time::Instant::now();
        let mut dialled = dial();
        while woke && dialled.is_err() && begun.elapsed() < WAKE_PATIENCE && self.pid_of(id) != 0 {
            std::thread::sleep(std::time::Duration::from_millis(3));
            dialled = dial();
        }
        dialled?;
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
    /// After a wake the program may not listen yet: a refused connection is tried again every 3 ms (a refusal
    /// comes back at once), as the `dial` road does, until it is taken, the container ends, or half a minute
    /// passes.
    fn connect_vm(&self, id: &str, host_port: u16, woke: bool) -> Option<TcpStream> {
        let address = self
            .lock()
            .uplink
            .as_ref()
            .and_then(|u| u.address)
            .map(|a| a.address())?;
        let to = std::net::SocketAddr::new(address, host_port);
        let begun = std::time::Instant::now();
        loop {
            match TcpStream::connect_timeout(&to, std::time::Duration::from_millis(200)) {
                Ok(server) => return Some(server),
                Err(e)
                    if woke
                        && e.kind() == std::io::ErrorKind::ConnectionRefused
                        && begun.elapsed() < WAKE_PATIENCE
                        && self.pid_of(id) != 0 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(3));
                }
                Err(_) => return None,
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
                copy(up_from, &up_to, || drop(up_to.shutdown(Shutdown::Write)));
            });
        let to_client = client.try_clone().map_err(io)?;
        copy(&server, &to_client, || {
            drop(to_client.shutdown(Shutdown::Write))
        });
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
