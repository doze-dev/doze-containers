//! The Mac's side of published ports: a socket for each binding (TCP or UDP, IPv4 or IPv6), its thread, and taking
//! them away. What a connection does once accepted is `ports.rs`; a datagram, `udp.rs`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::Protocol;
use doze_runspec::net::Published;

use super::closing::{self, Closer, Open};
use super::{Engine, fault};

/// How long after this engine let go of an address a bind of it that fails "in use" is tried again
/// ([`Engine::bind_serving`]), and for how long.
const LET_GO_LATELY: Duration = Duration::from_secs(5);
const REBIND_PATIENCE: Duration = Duration::from_secs(1);

/// One listening socket of a published port or of a name.
#[derive(Debug)]
pub(crate) struct Bound {
    address: SocketAddr,
    udp: bool,
    closer: Closer,
}

impl Bound {
    /// The record of a socket whose thread has the other half of `closer`.
    pub(crate) fn new(address: SocketAddr, udp: bool, closer: Closer) -> Self {
        Self {
            address,
            udp,
            closer,
        }
    }

    /// Whether this is a listener on `port` of that protocol.
    pub(super) fn holds(&self, port: u16, udp: bool) -> bool {
        self.address.port() == port && self.udp == udp
    }

    /// Ends the serving loop, and returns once its socket is let go (`closing.rs`).
    pub(crate) fn close(&self) {
        self.closer.close();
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
            if !matches!(binding.protocol, Protocol::Tcp | Protocol::Udp) {
                continue;
            }
            let bound = closing::pair().and_then(|p| Ok((p, self.bind_serving(address, udp)?)));
            let ((closer, open), serving) = match bound {
                Ok(bound) => bound,
                Err(e) => {
                    opened.iter().for_each(Bound::close);
                    if e.kind() == std::io::ErrorKind::AddrInUse {
                        self.port_taken(id, name, address, udp);
                    }
                    return Err(fault(
                        ErrorCode::Internal,
                        bind_failed(name, id, address, udp, &e),
                    ));
                }
            };
            if self.serve(id, binding, serving, open) {
                opened.push(Bound::new(address, udp, closer));
            }
        }
        let mut inner = self.lock();
        inner.runtime.entry(id.to_owned()).or_default().bound = published.to_vec();
        inner.listeners.insert(id.to_owned(), opened);
        self.need_over(&mut inner, super::needs::PORT_TAKEN, id);
        let labels = inner
            .store
            .containers
            .get(id)
            .map(|r| r.request.labels.clone())
            .unwrap_or_default();
        drop(inner);
        let exposed = self.exposed_tcp(id);
        let plan = self
            .names_lock()
            .claim(id, name, &labels, (published, &exposed));
        if let Some(plan) = plan {
            let named = self.name_listeners(id, &plan);
            if let Some(listeners) = self.lock().listeners.get_mut(id) {
                listeners.extend(named);
            }
        }
        Ok(())
    }

    /// A socket for `address`. Under load the kernel now and then still holds an address for a moment after
    /// `close_ports` returned: the serving thread had returned and its listener was closed,
    /// the copies too, SO_REUSEADDR is set, and no descriptor of the port was left in this process (a scan of
    /// `/dev/fd` at the failed bind), nor any socket of it in `lsof` 80 ms later; the port bound again 36 us to
    /// 40 ms after the failure (notes/HISTORY.md, 3 Dec). With nothing to wait on, a `docker restart` that binds at once found
    /// its own port "already in use". So an address this engine let go of in the last few seconds is tried again
    /// for up to a second; one held by another process fails at once.
    fn bind_serving(&self, address: SocketAddr, udp: bool) -> std::io::Result<Serving> {
        let once = || {
            if udp {
                super::udp::bind(address).map(Serving::Udp)
            } else {
                listen(address).map(|(l, only)| Serving::Tcp(l, only))
            }
        };
        let ours = self
            .lock()
            .ports_let_go
            .get(&address)
            .is_some_and(|at| at.elapsed() < LET_GO_LATELY);
        let until = Instant::now() + REBIND_PATIENCE;
        loop {
            match once() {
                Err(e)
                    if ours
                        && e.kind() == std::io::ErrorKind::AddrInUse
                        && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(2));
                }
                other => return other,
            }
        }
    }

    /// The thread of one bound socket; says whether it runs.
    fn serve(
        self: &Arc<Self>,
        id: &str,
        binding: &Published,
        serving: Serving,
        open: Open,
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
                Self::serving(&engine, &id, (port, host_port), serving, open);
            })
            .is_ok()
    }

    /// The loop of one bound socket, until it is closed; the socket is dropped on return.
    fn serving(
        engine: &Arc<Self>,
        id: &str,
        (port, host_port): (u16, u16),
        serving: Serving,
        open: Open,
    ) {
        match serving {
            Serving::Tcp(listener, only) => {
                open.accept(listener, |connection| {
                    let to = connection.local_addr().map(|a| a.ip());
                    if only.is_some_and(|ip| to.ok() != Some(ip)) {
                        let _ = connection.shutdown(Shutdown::Both);
                        return;
                    }
                    engine.carry(id, port, host_port, connection);
                });
            }
            Serving::Udp(socket) => engine.serve_udp(id, port, socket, open),
        }
    }

    /// Closes a container's listeners: it is no longer running to anyone.
    pub(crate) fn close_ports(&self, id: &str) {
        self.names_lock().release(id);
        let listeners = {
            let mut inner = self.lock();
            inner.ports_closing.insert(id.to_owned());
            inner.listeners.remove(id)
        };
        for bound in listeners.iter().flatten() {
            bound.close();
        }
        let addresses: Vec<SocketAddr> = listeners.iter().flatten().map(|b| b.address).collect();
        let mut inner = self.lock();
        inner.ports_closing.remove(id);
        let now = Instant::now();
        inner
            .ports_let_go
            .retain(|_, at| at.elapsed() < LET_GO_LATELY);
        inner
            .ports_let_go
            .extend(addresses.into_iter().map(|a| (a, now)));
        drop(inner);
        self.changed.notify_all();
    }

    /// Whether a container still holds ports on the Mac (listening, or being let go).
    pub(crate) fn holds_ports(inner: &super::Inner<F>, id: &str) -> bool {
        inner.listeners.contains_key(id) || inner.ports_closing.contains(id)
    }
}
