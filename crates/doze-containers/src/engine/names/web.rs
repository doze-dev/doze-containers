//! The engine's listeners for a container's names, and the web port found at the first connection.
//!
//! - Each of the container's own TCP ports is a listener at its name (translated by the network daemon:
//!   `db.containers.doze:5432`). A connection is carried as one to a published port is, by the agent's dial port
//!   (no NAT road: nothing is published), and wakes a sleeping container the same way.
//! - The front door's route is one more listener of the name. Where the name is translated it is registered as one
//!   of the name's ports (the highest not used there), and the route names that public address: the
//!   network daemon translates only connections to a name's own address, so the front door could not reach the
//!   listener at the gateway itself (its connections there timed out: https by name, found 9 Dec). Its first
//!   connection wakes the container if it sleeps and finds the web port: the container's listening ports (the
//!   agent's `listening`), each sent a TLS client hello then, if it said neither, a plain `GET`, through the dial port
//!   (`doze_guest::webprobe`); the first that speaks HTTP, else the first that speaks TLS. It is kept until the
//!   container starts again. A port found speaking TLS moves the route to [`doze_names::front::TLS_UNCHECKED`], so the
//!   front door speaks TLS to it; that first plain request is answered with a page that loads again at once.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use doze_containers_proto::frames::Deframer;
use doze_containers_proto::guest::{Answer, DIAL_CONNECTED, LISTENING_FEATURE, Op};
use doze_fs::fs::Fs;
use doze_guest::webprobe::{self, Speaks};

use super::Plan;
use crate::engine::Engine;
use crate::engine::listen::Bound;

/// How long one probe waits for a port's answer.
const ANSWER_WAIT: Duration = Duration::from_millis(300);
/// How long the first connection waits for a container just started (or woken) to listen at all.
const LISTEN_WAIT: Duration = Duration::from_secs(5);
/// The most ports probed.
const PROBED_MOST: usize = 16;

/// What a name listener does with a connection.
#[derive(Debug, Clone, Copy)]
pub(super) enum Role {
    /// Carried to this container port.
    Port(u16),
    /// The front door's: to the web port.
    Front,
}

/// The public port of a route's listener on a translated name: the highest not yet used there (never the front door's
/// 80 or 443).
fn route_port(used: &[u16]) -> u16 {
    (1024..=u16::MAX)
        .rev()
        .find(|p| !used.contains(p))
        .unwrap_or(u16::MAX)
}

impl<F: Fs> Engine<F> {
    /// Listens for a container's names as `plan` says and routes each name to its listener; returns the listeners,
    /// which close with the container's other ports.
    #[allow(clippy::print_stderr)] // WHY: a name's port not reached is said in the daemon's log; the name still resolves
    pub(crate) fn name_listeners(self: &Arc<Self>, id: &str, plan: &Plan) -> Vec<Bound> {
        let mut bound = Vec::new();
        let mut ports: Vec<(u16, SocketAddr)> = Vec::new();
        if plan.own.translated() {
            for port in &plan.ports {
                if let Some((b, at)) = self.public_listener(id, plan, *port, Role::Port(*port)) {
                    ports.push((*port, at));
                    bound.push(b);
                }
            }
        }
        let https = self.names_lock().web_of(id).is_some_and(|(_, s)| s);
        let mut taken = plan.ports.clone();
        let mut front: Option<SocketAddr> = None;
        for (lease, port) in &plan.routes {
            let at = match port {
                Some(p) => ports
                    .iter()
                    .find(|(q, _)| q == p)
                    .map(|(_, a)| *a)
                    .or_else(|| {
                        let (b, at) = self.route_listener(id, plan, Role::Port(*p), &mut taken)?;
                        bound.push(b);
                        ports.push((*p, at));
                        Some(at)
                    }),
                None => front.or_else(|| {
                    let (b, at) = self.route_listener(id, plan, Role::Front, &mut taken)?;
                    bound.push(b);
                    front = Some(at);
                    Some(at)
                }),
            };
            let Some(at) = at else { continue };
            let scheme = if https && port.is_none() {
                doze_names::front::TLS_UNCHECKED
            } else {
                ""
            };
            if let Err(e) = lease.route(&format!("{scheme}{at}")) {
                eprintln!("{}: {e}", lease.name.host);
            }
        }
        bound
    }

    /// A listener for one of the name's ports, `public`; returns it with the address the name reaches it at (the
    /// name's own, on `public`, whatever it is really bound to).
    #[allow(clippy::print_stderr)] // WHY: a name's port not reached is said in the daemon's log; the name still resolves
    pub(super) fn public_listener(
        self: &Arc<Self>,
        id: &str,
        plan: &Plan,
        public: u16,
        role: Role,
    ) -> Option<(Bound, SocketAddr)> {
        match plan.own.listen(public) {
            Ok(listener) => {
                let at = listener.addr();
                let (socket, forwarding) = listener.into_parts();
                if let Some(f) = forwarding {
                    self.names_lock().keep(id, f);
                }
                self.serve_name(id, socket, role).map(|(b, _)| (b, at))
            }
            Err(e) => {
                eprintln!("{}:{public}: {e}", plan.own.name.host);
                None
            }
        }
    }

    /// A listener for a route. Where the name is translated, one of its ports (the highest not `taken`, which it then
    /// is), so the front door reaches it at the name; elsewhere a free port of the name's own address.
    #[allow(clippy::print_stderr)] // WHY: a route not had is said in the daemon's log
    fn route_listener(
        self: &Arc<Self>,
        id: &str,
        plan: &Plan,
        role: Role,
        taken: &mut Vec<u16>,
    ) -> Option<(Bound, SocketAddr)> {
        if plan.own.translated() {
            let public = route_port(taken);
            taken.push(public);
            return self.public_listener(id, plan, public, role);
        }
        match TcpListener::bind((plan.own.bind_addr(), 0)) {
            Ok(socket) => self.serve_name(id, socket, role),
            Err(e) => {
                eprintln!("{}: no route: {e}", plan.own.name.host);
                None
            }
        }
    }

    /// The thread of one name listener, and its record.
    fn serve_name(
        self: &Arc<Self>,
        id: &str,
        socket: TcpListener,
        role: Role,
    ) -> Option<(Bound, SocketAddr)> {
        let at = socket.local_addr().ok()?;
        let (closed, released) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let copy = socket.try_clone().ok().map(socket2::Socket::from);
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let (stop, done) = (Arc::clone(&closed), Arc::clone(&released));
        std::thread::Builder::new()
            .name("name".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                for connection in socket.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(connection) = connection else { continue };
                    match role {
                        Role::Port(port) => engine.carry(&id, port, 0, connection),
                        Role::Front => engine.front(&id, connection),
                    }
                }
                drop(socket);
                done.store(true, Ordering::Release);
            })
            .ok()?;
        Some((Bound::tcp(at, closed, released, copy), at))
    }

    /// A connection from the front door: to the web port, found first if it is not known.
    #[allow(clippy::print_stderr)] // WHY: a connection not carried is answered in words; the log says it too
    fn front(self: &Arc<Self>, id: &str, client: TcpStream) {
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let _ = std::thread::Builder::new()
            .name("name-front".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                if let Some((port, _)) = engine.names_lock().web_of(&id) {
                    return engine.carry(&id, port, engine.published_at(&id, port), client);
                }
                match engine.find_web(&id) {
                    Ok((port, false)) => {
                        engine.carry(&id, port, engine.published_at(&id, port), client)
                    }
                    Ok((_, true)) => answer(
                        &client,
                        "200 OK",
                        "Refresh: 0\r\n",
                        "This service speaks https: loading it again.\n",
                    ),
                    Err(why) => {
                        eprintln!("{id}: {why}");
                        answer(&client, "502 Bad Gateway", "", &format!("{why}\n"));
                    }
                }
            });
    }

    /// Finds and records the web port: wakes the container if it sleeps, lists its listening ports, probes them.
    fn find_web(self: &Arc<Self>, id: &str) -> Result<(u16, bool), String> {
        let (host, first) = {
            let names = self.names_lock();
            (names.host_of(id).unwrap_or_default(), names.ports_of(id))
        };
        self.rouse(id, crate::engine::Trigger::Connection { port: 0 })
            .map_err(|f| format!("{host}: {}", f.message))?;
        let agent = self.agent().map_err(|f| f.message)?;
        let listening = if agent
            .capabilities()
            .features
            .iter()
            .any(|f| f == LISTENING_FEATURE)
        {
            let until = Instant::now() + LISTEN_WAIT;
            loop {
                let ports = match agent.call(Op::Listening {
                    container: id.to_owned(),
                }) {
                    Ok(Answer::Listening(ports)) => ports,
                    _ => Vec::new(),
                };
                if !ports.is_empty() || Instant::now() >= until {
                    break ports;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        } else {
            first.clone()
        };
        let (mut tls, mut unasked) = (None, Vec::new());
        let order = webprobe::probe_order(&listening, &first, PROBED_MOST);
        for port in &order {
            match probe(&*agent, id, *port, &host) {
                Some(Speaks::Http) => return Ok(self.found(id, *port, false)),
                Some(Speaks::Https) if tls.is_none() => tls = Some(*port),
                None => unasked.push(*port),
                _ => {}
            }
        }
        if let Some(port) = tls {
            return Ok(self.found(id, port, true));
        }
        // No session to probe with (an agent or helper without the dial port): a web port by its number, or the one
        // port there is, as before probing.
        let guess = unasked
            .iter()
            .find(|p| webprobe::WEB.contains(p))
            .or_else(|| (order.len() == 1).then(|| unasked.first()).flatten());
        if let Some(port) = guess {
            return Ok(self.found(id, *port, false));
        }
        let said: Vec<String> = listening.iter().map(u16::to_string).collect();
        Err(format!(
            "{host}: no port of this container answers http (listening: {}); name its web port with --label {}=PORT",
            if said.is_empty() {
                "none".to_owned()
            } else {
                said.join(", ")
            },
            super::rule::HTTP_PORT_LABEL
        ))
    }

    /// Records the web port; one speaking TLS moves the front door's routes to it to TLS.
    #[allow(clippy::print_stderr)] // WHY: what was found is said in the daemon's log
    fn found(&self, id: &str, port: u16, https: bool) -> (u16, bool) {
        let mut names = self.names_lock();
        names.found_web(id, port, https);
        eprintln!(
            "{}: web port {port}{}",
            names.host_of(id).unwrap_or_default(),
            if https { " (https)" } else { "" }
        );
        if https {
            names.tls_routes(id);
        }
        (port, https)
    }
}

/// What a port says to the probe: a TLS client hello, then a plain `GET` if it said neither; `None` when no
/// session could be had to ask it.
fn probe(agent: &dyn crate::agent::Agent, id: &str, port: u16, host: &str) -> Option<Speaks> {
    let ask = |bytes: &[u8]| {
        agent
            .dial_port(id, port, bytes, 0)
            .map(|session| webprobe::classify(&answer_of(&session)))
    };
    match ask(&webprobe::tls_client_hello(host))? {
        Speaks::Other => ask(&webprobe::http_request(host)),
        said => Some(said),
    }
}

/// The first bytes the container sends back on a dial-port session, within [`ANSWER_WAIT`]. The session is not given
/// back: it is closed with the probe.
fn answer_of(session: &crate::handover::Handed) -> Vec<u8> {
    let mut conn = session.stream();
    let _ = conn.set_read_timeout(Some(ANSWER_WAIT));
    let until = Instant::now() + ANSWER_WAIT;
    let (mut frames, mut got, mut answered) = (Deframer::new(), Vec::new(), false);
    let mut chunk = [0u8; 4096];
    while got.len() < webprobe::ANSWER_BYTES && Instant::now() < until && !frames.ended() {
        let n = match conn.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut data = chunk.get(..n).unwrap_or_default();
        if !answered {
            match data.split_first() {
                Some((&DIAL_CONNECTED, rest)) => data = rest,
                _ => break,
            }
            answered = true;
        }
        let fed = frames.feed(data, |payload| {
            got.extend_from_slice(payload);
            Ok::<(), ()>(())
        });
        if fed.is_err() {
            break;
        }
    }
    let _ = conn.shutdown(Shutdown::Both);
    got.truncate(webprobe::ANSWER_BYTES);
    got
}

/// A short answer of our own to the front door, and the connection's end.
fn answer(client: &TcpStream, status: &str, more: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n{more}Cache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut out = client;
    let _ = out
        .write_all(head.as_bytes())
        .and_then(|()| out.write_all(body.as_bytes()));
    let _ = client.shutdown(Shutdown::Both);
}

impl<F: Fs> Engine<F> {
    /// The TCP ports a container exposes: its image's (`EXPOSE`) and its own (`--expose`).
    pub(crate) fn exposed_tcp(&self, id: &str) -> Vec<u16> {
        let (expose, image) = {
            let inner = self.lock();
            let Some(record) = inner.store.containers.get(id) else {
                return Vec::new();
            };
            let image = inner
                .store
                .images
                .iter()
                .find(|i| i.digest == record.image_digest)
                .cloned();
            (record.request.expose.clone(), image)
        };
        let from_image = image
            .and_then(|i| self.image_config(&i).ok())
            .map(|c| c.config.exposed_ports.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut ports: Vec<u16> = from_image
            .iter()
            .chain(&expose)
            .filter_map(|key| doze_runspec::parse_port_spec(key).ok())
            .flatten()
            .filter(|m| m.protocol == doze_runspec::Protocol::Tcp)
            .map(|m| m.container_port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }
}

impl<F: Fs> Engine<F> {
    /// The host port a container publishes `port` on, on every IPv4 address, or 0: a front door connection to a
    /// published web port takes the published port's road (NAT when it may, the dial port otherwise), not only the
    /// dial port.
    fn published_at(&self, id: &str, port: u16) -> u16 {
        self.lock()
            .runtime
            .get(id)
            .and_then(|r| {
                r.bound.iter().find(|p| {
                    p.container_port == port
                        && p.protocol == doze_runspec::Protocol::Tcp
                        && p.host_ip == std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
                })
            })
            .map_or(0, |p| p.host_port)
    }
}
