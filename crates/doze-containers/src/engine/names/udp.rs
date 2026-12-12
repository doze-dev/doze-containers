//! A container's own UDP ports at its name (decision 0026; decision 0023's "UDP by name"), from the Mac: each port
//! it exposes or publishes as `/udp` is a UDP socket of the engine on the doze network's gateway, registered as
//! `<port>/udp` for the name (doze-names `Lease::listen_udp`), which the network daemon translates
//! `dns.containers.doze:53/udp` to. Each datagram is carried as one to a published UDP port is (`engine/udp.rs`):
//! one session per client, by the agent's `dial` with `"protocol":"udp"`, waking a sleeping container. Where the
//! zone's network does not run, nothing is listened for: the name is 127.0.0.1, and only published ports reach it.
//!
//! Not here: a network daemon from before UDP skips `/udp` ports, so they are not reached until doze's netd carries
//! UDP; and a port the container neither exposes nor publishes.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use doze_fs::fs::Fs;
use doze_runspec::Protocol;

use super::Plan;
use super::own::own_ports_of;
use crate::engine::Engine;
use crate::engine::listen::Bound;

/// The send buffer of a name's UDP socket: macOS sends no datagram larger than it (9,216 bytes by default), and an
/// answer up to UDP's 65,507 must go whole (as `engine/udp.rs`'s published sockets).
const SEND_BUFFER: usize = 2 * 65_536;

impl<F: Fs> Engine<F> {
    /// The ports of `protocol` a container exposes: its image's (`EXPOSE`) and its own (`--expose`).
    pub(crate) fn exposed(&self, id: &str, protocol: Protocol) -> Vec<u16> {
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
            .filter(|m| m.protocol == protocol)
            .map(|m| m.container_port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    /// The UDP sockets of a container's name, where the name is translated; they close with its other ports.
    pub(super) fn udp_name_listeners(self: &Arc<Self>, id: &str, plan: &Plan) -> Vec<Bound> {
        if !plan.own.translated() {
            return Vec::new();
        }
        let published = self
            .lock()
            .runtime
            .get(id)
            .map(|r| r.bound.clone())
            .unwrap_or_default();
        own_ports_of(&published, &self.exposed(id, Protocol::Udp), Protocol::Udp)
            .into_iter()
            .filter_map(|port| self.udp_name_listener(id, plan, port))
            .collect()
    }

    /// One UDP port of the name, and its thread.
    #[allow(clippy::print_stderr)] // WHY: a name's port not reached is said in the daemon's log; the name still resolves
    fn udp_name_listener(self: &Arc<Self>, id: &str, plan: &Plan, port: u16) -> Option<Bound> {
        let listener = match plan.own.listen_udp(port) {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("{}:{port}/udp: {e}", plan.own.name.host);
                return None;
            }
        };
        let at = listener.addr();
        let (socket, forwarding) = listener.into_parts();
        if let Some(f) = forwarding {
            self.names_lock().keep(id, f);
        }
        let _ = socket2::SockRef::from(&socket).set_send_buffer_size(SEND_BUFFER);
        self.serve_name_udp(id, port, socket, at)
    }

    fn serve_name_udp(
        self: &Arc<Self>,
        id: &str,
        port: u16,
        socket: UdpSocket,
        at: SocketAddr,
    ) -> Option<Bound> {
        let (closed, released) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let copy = socket.try_clone().ok().map(socket2::Socket::from);
        let (engine, id) = (Arc::clone(self), id.to_owned());
        let (stop, done) = (Arc::clone(&closed), Arc::clone(&released));
        std::thread::Builder::new()
            .name("name-udp".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                engine.serve_udp(&id, port, &socket, &stop);
                drop(socket);
                done.store(true, Ordering::Release);
            })
            .ok()?;
        Some(Bound::udp(at, closed, released, copy))
    }
}
