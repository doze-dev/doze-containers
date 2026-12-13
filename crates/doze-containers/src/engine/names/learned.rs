//! The ports a container was found listening on, reached at its name too (decision 0023, amended 12 Dec): an API
//! on 3000 that its image never exposed is `api.blog.containers.doze:3000`, with no `--expose` and no `-p`.
//!
//! The agent's `listening` look (`engine/listening.rs`) finds them; each one the name does not answer on yet, and not
//! the front door's 80 or 443, becomes one more listener of the name, as an exposed port's is, and one more port in the
//! name's view, so every surface says it is reached there. A connection to one wakes a sleeping container as any
//! other port at the name does. Only where the name is translated (it has an address of its own): elsewhere the name
//! is 127.0.0.1, and a port there would be this Mac's, not the container's.
//!
//! Ports are only added during a run. One the container stops listening on keeps its listener until the container
//! stops (a connection to it is refused by the container, as it would be with `--expose`); the next start plans the
//! name from its exposed and published ports again, and the looks add what it listens on then.

use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_names::Lease;

use super::own::FRONT_DOOR_PORTS;
use super::web::Role;
use super::{Names, Plan};
use crate::engine::Engine;

impl Names {
    /// Of the ports `id` listens on, those its name does not answer on yet: added to its ports and to its own name's
    /// view, and returned with the name to listen at. `None` when it holds no translated name or nothing is new.
    pub(crate) fn learned(&mut self, id: &str, listening: &[u16]) -> Option<(Lease, Vec<u16>)> {
        let held = self.held.get_mut(id)?;
        if !held.lease.translated() {
            return None;
        }
        let new: Vec<u16> = listening
            .iter()
            .copied()
            .filter(|p| !FRONT_DOOR_PORTS.contains(p) && !held.ports.contains(p))
            .collect();
        if new.is_empty() {
            return None;
        }
        held.ports.extend(&new);
        held.ports.sort_unstable();
        if let Some(own) = held.views.first_mut() {
            own.ports.extend(&new);
            own.ports.sort_unstable();
            own.ports.dedup();
        }
        Some((held.lease.clone(), new))
    }
}

impl<F: Fs> Engine<F> {
    /// Listens at a container's name on each port it was found listening on that the name did not answer on; the
    /// listeners close with its other ports. Nothing while it holds no listeners (it is not running to anyone).
    pub(crate) fn listen_learned(self: &Arc<Self>, id: &str, listening: &[u16]) {
        if !self.lock().listeners.contains_key(id) {
            return;
        }
        let Some((own, ports)) = self.names_lock().learned(id, listening) else {
            return;
        };
        let plan = Plan {
            own,
            ports: Vec::new(),
            routes: Vec::new(),
        };
        let opened: Vec<_> = ports
            .iter()
            .filter_map(|p| self.public_listener(id, &plan, *p, Role::Port(*p)))
            .map(|(bound, _)| bound)
            .collect();
        let mut inner = self.lock();
        match inner.listeners.get_mut(id) {
            Some(listeners) => listeners.extend(opened),
            // Its ports closed while these opened: they close too.
            None => opened.iter().for_each(crate::engine::listen::Bound::close),
        }
    }
}
