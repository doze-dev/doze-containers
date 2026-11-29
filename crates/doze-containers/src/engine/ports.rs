//! Published ports on the Mac: a listener for each binding, and each accepted connection carried to the
//! container through the agent's `dial`. No address of the guest has to be reachable from the Mac.
//!
//! A listener lives for as long as its container is `running` to its clients, which includes while it sleeps:
//! a connection then wakes the VM and the container first, and is carried once they are up. Nothing on that path
//! has a timeout followed by a retry: the wake either works or the connection is closed.

use std::io::{Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;
use doze_runspec::Protocol;
use doze_runspec::net::Published;

use super::{Engine, fault};

/// One listening socket of a published port.
#[derive(Debug)]
pub(crate) struct Bound {
    address: SocketAddr,
    closed: Arc<AtomicBool>,
}

impl Bound {
    /// Ends the accept loop: the flag is set and a connection of our own wakes the thread to see it.
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let wake = if self.address.ip().is_unspecified() {
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), self.address.port())
        } else {
            self.address
        };
        let _ = TcpStream::connect_timeout(&wake, std::time::Duration::from_millis(200));
    }
}

static DIALS: AtomicU64 = AtomicU64::new(0);
/// How long a connection that woke its container waits for the program in it to listen.
const WAKE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

/// Copies one direction until it ends, and passes the end on as a half-close.
fn copy(mut from: impl Read, mut to: impl Write, done: impl FnOnce()) {
    let mut chunk = vec![0u8; 64 * 1024];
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
    /// Opens the listeners of a container's published ports. A container that slept keeps its listeners, and
    /// then there is nothing to open. TCP on IPv4 addresses only: the agent's `dial` this engine speaks is TCP,
    /// and macOS's `::` listener would take the IPv4 port with it.
    ///
    /// # Errors
    /// `conflict`, in Docker's words, when another process on the Mac holds a port; nothing stays open then.
    pub(crate) fn open_ports(
        self: &Arc<Self>,
        id: &str,
        name: &str,
        published: &[Published],
    ) -> Result<(), Fault> {
        if self.lock().listeners.contains_key(id) {
            return Ok(());
        }
        let mut opened = Vec::new();
        for binding in published
            .iter()
            .filter(|p| p.protocol == Protocol::Tcp && p.host_ip.is_ipv4())
        {
            let address = SocketAddr::new(binding.host_ip, binding.host_port);
            let listener = match TcpListener::bind(address) {
                Ok(listener) => listener,
                Err(e) => {
                    opened.iter().for_each(Bound::close);
                    let message = format!(
                        "failed to set up container networking: driver failed programming external connectivity on endpoint {name} ({id}): failed to bind host port {address}/tcp: {}",
                        if e.kind() == std::io::ErrorKind::AddrInUse {
                            "address already in use".to_owned()
                        } else {
                            e.to_string()
                        }
                    );
                    return Err(fault(ErrorCode::Internal, message));
                }
            };
            let closed = Arc::new(AtomicBool::new(false));
            let bound = Bound {
                address,
                closed: Arc::clone(&closed),
            };
            let (engine, id, port) = (Arc::clone(self), id.to_owned(), binding.container_port);
            let spawned = std::thread::Builder::new()
                .name("port".into())
                .stack_size(128 * 1024)
                .spawn(move || {
                    for connection in listener.incoming() {
                        if closed.load(Ordering::Relaxed) {
                            break;
                        }
                        if let Ok(connection) = connection {
                            engine.carry(&id, port, connection);
                        }
                    }
                });
            if spawned.is_ok() {
                opened.push(bound);
            }
        }
        let mut inner = self.lock();
        if let Some(runtime) = inner.runtime.get_mut(id) {
            runtime.bound = published.to_vec();
        }
        inner.listeners.insert(id.to_owned(), opened);
        Ok(())
    }

    /// Closes a container's listeners: it is no longer running to anyone.
    pub(crate) fn close_ports(&self, id: &str) {
        let listeners = self.lock().listeners.remove(id);
        for bound in listeners.iter().flatten() {
            bound.close();
        }
    }

    /// One accepted connection, on a thread of its own: the container is woken if it sleeps (and the VM with
    /// it), the agent connects to the container's port, and bytes go both ways until both directions end.
    #[allow(clippy::print_stderr)] // WHY: a connection that could not be carried is closed; the daemon's log says why
    fn carry(self: &Arc<Self>, id: &str, port: u16, client: TcpStream) {
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let _ = std::thread::Builder::new()
            .name("relay".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                engine.busy();
                let _ = client.set_nodelay(true);
                if let Err(why) = engine.relay(&id, port, &client) {
                    eprintln!("published port {port} of {id}: {}", why.message);
                    let _ = client.shutdown(Shutdown::Both);
                }
                engine.idle();
            });
    }

    fn relay(self: &Arc<Self>, id: &str, port: u16, client: &TcpStream) -> Result<(), Fault> {
        let woke = self.inspect(id)?.asleep;
        self.rouse(id)?;
        let agent = self.agent()?;
        let ticket = StreamTicket(format!(
            "d-{}-{}",
            std::process::id(),
            DIALS.fetch_add(1, Ordering::Relaxed)
        ));
        let dial = || {
            agent.call(Op::Dial {
                container: id.to_owned(),
                port,
                address: None,
                stdio: ticket.clone(),
                protocol: None,
            })
        };
        // A container this connection has just woken is not listening yet, and nothing says when it does but
        // its port: the dial is made again every few milliseconds until the program listens, the container
        // ends, or half a minute passes. This waits for the service, as its client would have to; a container
        // that was awake is dialled once.
        let begun = std::time::Instant::now();
        let mut dialled = dial();
        while woke && dialled.is_err() && begun.elapsed() < WAKE_PATIENCE && self.pid_of(id) != 0 {
            std::thread::sleep(std::time::Duration::from_millis(3));
            dialled = dial();
        }
        dialled?;
        let count = |by: i32| {
            if let Some(runtime) = self.lock().runtime.get_mut(id) {
                runtime.carrying = runtime.carrying.saturating_add_signed(by);
            }
        };
        count(1);
        let carried = self.join(&*agent, &ticket, client);
        count(-1);
        self.touch_service(id);
        carried
    }

    /// The two directions of one carried connection, until both have ended.
    fn join(
        &self,
        agent: &dyn crate::agent::Agent,
        ticket: &StreamTicket,
        client: &TcpStream,
    ) -> Result<(), Fault> {
        let stream = agent.open_stream(ticket)?;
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
