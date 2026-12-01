//! The Mac's side of published ports: a socket for each binding (TCP or UDP, IPv4 or IPv6), its thread, and taking
//! them away. What a connection does once accepted is `ports.rs`; a datagram, `udp.rs`.

use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::Protocol;
use doze_runspec::net::Published;

use super::{Engine, fault};

/// One listening socket of a published port.
#[derive(Debug)]
pub(crate) struct Bound {
    address: SocketAddr,
    udp: bool,
    closed: Arc<AtomicBool>,
    /// Set by the serving thread once its socket is let go.
    released: Arc<AtomicBool>,
    /// Another descriptor of the same socket, to wake the serving thread by shutting it down.
    socket: Option<socket2::Socket>,
}

impl Bound {
    /// Ends the serving loop: the flag is set and a connection (or datagram) of our own wakes the thread to see it.
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        // On Linux a shutdown of the socket wakes a thread blocked in its `accept` (EINVAL) or `recv`, whatever
        // the network does with a connection to the port. The connection of our own below may never reach the
        // socket on a Linux host: the kernel's translation of published ports sends 127.0.0.1:PORT straight to
        // the container (the listener then stayed, and the next `docker run -p` of the port failed with "address
        // already in use": found 1 Dec by spikes/e0-containers/linux/ports.sh).
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
        let wake = match self.address.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => {
                SocketAddr::new(Ipv4Addr::LOCALHOST.into(), self.address.port())
            }
            IpAddr::V6(ip) if ip.is_unspecified() => {
                SocketAddr::new(Ipv6Addr::LOCALHOST.into(), self.address.port())
            }
            _ => self.address,
        };
        if self.udp {
            let from = if wake.is_ipv6() {
                "[::1]:0"
            } else {
                "127.0.0.1:0"
            };
            let _ = UdpSocket::bind(from).and_then(|s| s.send_to(&[], wake));
        } else {
            let _ = TcpStream::connect_timeout(&wake, std::time::Duration::from_millis(200));
        }
        // The port is free only once the thread has dropped its socket: a restart binds it again at once
        // (`docker restart` of a published-port container failed 9 times in 20 with "failed to bind host port").
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !self.released.load(Ordering::Acquire) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

/// A bound socket, before its thread takes it.
enum Serving {
    /// A listener, and the one address it answers on when it had to be bound to all of them.
    Tcp(TcpListener, Option<IpAddr>),
    Udp(UdpSocket),
}

/// Docker's words when a host port cannot be had.
fn bind_failed(name: &str, id: &str, address: SocketAddr, udp: bool, e: &std::io::Error) -> String {
    let why = if e.kind() == std::io::ErrorKind::AddrInUse {
        "address already in use".to_owned()
    } else {
        e.to_string()
    };
    let shown = match address {
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
        SocketAddr::V4(v4) => v4.to_string(),
    };
    format!(
        "failed to set up container networking: driver failed programming external connectivity on endpoint {name} ({id}): failed to bind host port {shown}/{}: {why}",
        if udp { "udp" } else { "tcp" }
    )
}

/// A listener for `address`; an IPv6 one takes IPv6 only, beside the IPv4 one Docker also makes.
///
/// macOS lets a user bind a port below 1024 on the wildcard address and on no other: a privileged port on one
/// address (`-p 127.0.0.1:80:80`) is bound on the wildcard of its family instead, and a connection made to any
/// other address is closed at once (the second of the pair returned). The port is then held on every address.
fn listen(address: SocketAddr) -> std::io::Result<(TcpListener, Option<IpAddr>)> {
    let bind = |at: SocketAddr| -> std::io::Result<TcpListener> {
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(at),
            socket2::Type::STREAM,
            None,
        )?;
        if at.is_ipv6() {
            socket.set_only_v6(true)?;
        }
        socket.set_reuse_address(true)?;
        socket.bind(&at.into())?;
        socket.listen(1024)?;
        Ok(socket.into())
    };
    match bind(address) {
        Err(e)
            if e.kind() == std::io::ErrorKind::PermissionDenied
                && address.port() < 1024
                && !address.ip().is_unspecified() =>
        {
            let any: IpAddr = if address.is_ipv6() {
                Ipv6Addr::UNSPECIFIED.into()
            } else {
                Ipv4Addr::UNSPECIFIED.into()
            };
            bind(SocketAddr::new(any, address.port())).map(|l| (l, Some(address.ip())))
        }
        bound => bound.map(|l| (l, None)),
    }
}

impl<F: Fs> Engine<F> {
    /// Opens the listeners of a container's published ports. A container that slept keeps its listeners, and
    /// then there is nothing to open. TCP and UDP, on IPv4 and IPv6 addresses (an IPv6 socket is IPv6 only, so
    /// the `0.0.0.0` and `::` that Docker publishes for one port are two sockets, as there).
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
        for binding in published {
            let address = SocketAddr::new(binding.host_ip, binding.host_port);
            let udp = binding.protocol == Protocol::Udp;
            let serving = match binding.protocol {
                Protocol::Tcp => listen(address).map(|(l, only)| Serving::Tcp(l, only)),
                Protocol::Udp => super::udp::bind(address).map(Serving::Udp),
                _ => continue,
            };
            let serving = match serving {
                Ok(serving) => serving,
                Err(e) => {
                    opened.iter().for_each(Bound::close);
                    return Err(fault(
                        ErrorCode::Internal,
                        bind_failed(name, id, address, udp, &e),
                    ));
                }
            };
            let closed = Arc::new(AtomicBool::new(false));
            let released = Arc::new(AtomicBool::new(false));
            let socket = match &serving {
                Serving::Tcp(listener, _) => listener.try_clone().ok().map(socket2::Socket::from),
                Serving::Udp(socket) => socket.try_clone().ok().map(socket2::Socket::from),
            };
            if self.serve(
                id,
                binding,
                serving,
                (Arc::clone(&closed), Arc::clone(&released)),
            ) {
                opened.push(Bound {
                    address,
                    udp,
                    closed,
                    released,
                    socket,
                });
            }
        }
        let mut inner = self.lock();
        inner.runtime.entry(id.to_owned()).or_default().bound = published.to_vec();
        inner.listeners.insert(id.to_owned(), opened);
        Ok(())
    }

    /// The thread of one bound socket; says whether it runs.
    fn serve(
        self: &Arc<Self>,
        id: &str,
        binding: &Published,
        serving: Serving,
        (closed, released): (Arc<AtomicBool>, Arc<AtomicBool>),
    ) -> bool {
        let (engine, id, port, host_port) = (
            Arc::clone(self),
            id.to_owned(),
            binding.container_port,
            binding.host_port,
        );
        std::thread::Builder::new()
            .name("port".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                Self::serving(&engine, &id, (port, host_port), serving, &closed);
                released.store(true, Ordering::Release);
            })
            .is_ok()
    }

    /// The loop of one bound socket, until it is closed; the socket is dropped on return.
    fn serving(
        engine: &Arc<Self>,
        id: &str,
        (port, host_port): (u16, u16),
        serving: Serving,
        closed: &AtomicBool,
    ) {
        match serving {
            Serving::Tcp(listener, only) => {
                for connection in listener.incoming() {
                    if closed.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(connection) = connection else { continue };
                    let to = connection.local_addr().map(|a| a.ip());
                    if only.is_some_and(|ip| to.ok() != Some(ip)) {
                        let _ = connection.shutdown(Shutdown::Both);
                        continue;
                    }
                    engine.carry(id, port, host_port, connection);
                }
            }
            Serving::Udp(socket) => engine.serve_udp(id, port, &socket, closed),
        }
    }

    /// Closes a container's listeners: it is no longer running to anyone.
    pub(crate) fn close_ports(&self, id: &str) {
        let listeners = {
            let mut inner = self.lock();
            inner.ports_closing.insert(id.to_owned());
            inner.listeners.remove(id)
        };
        for bound in listeners.iter().flatten() {
            bound.close();
        }
        self.lock().ports_closing.remove(id);
        self.changed.notify_all();
    }

    /// Whether a container still holds ports on the Mac (listening, or being let go).
    pub(crate) fn holds_ports(inner: &super::Inner<F>, id: &str) -> bool {
        inner.listeners.contains_key(id) || inner.ports_closing.contains(id)
    }
}
