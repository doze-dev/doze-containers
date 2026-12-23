//! Connections that wait for their container's program to listen, and what ends the wait when the program ends first.
//!
//! The wait itself is the agent's (`dialwait.rs` in the guest), for as long as the engine said. A container whose
//! process ends meanwhile will not listen, so its waiting connections are closed a moment after the exit rather than
//! at the bound. The moment is for an answer already on its way: a program that answered one connection and ended.

use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use doze_fs::fs::Fs;

use crate::engine::Engine;

/// How long after its container's exit a connection that has heard nothing yet is closed.
const LAST_ANSWER: Duration = Duration::from_secs(1);

/// Ends one connection's wait.
type End = Box<dyn Fn() + Send>;

/// The connections of one container that wait, each under a number of its own.
#[derive(Default)]
pub(crate) struct HeldClients {
    last: u64,
    held: Vec<(u64, End)>,
}

impl std::fmt::Debug for HeldClients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("HeldClients").field(&self.waiting()).finish()
    }
}

impl HeldClients {
    /// The numbers of those that wait now.
    pub(crate) fn waiting(&self) -> Vec<u64> {
        self.held.iter().map(|(n, _)| *n).collect()
    }
}

impl<F: Fs> Engine<F> {
    /// A connection to `id` begins to wait; `end` ends it. Its number, for [`Engine::let_through`].
    pub(super) fn hold(&self, id: &str, end: impl Fn() + Send + 'static) -> u64 {
        let mut inner = self.lock();
        let Some(runtime) = inner.runtime.get_mut(id) else {
            return 0;
        };
        let clients = &mut runtime.held_clients;
        clients.last += 1;
        // Its process ended between the look that said to wait and now: nothing will listen.
        if runtime.ticket.is_none() {
            end();
        }
        clients.held.push((clients.last, Box::new(end)));
        clients.last
    }

    /// The program took the connection, or the wait is over another way.
    pub(super) fn let_through(&self, id: &str, number: u64) {
        if let Some(runtime) = self.lock().runtime.get_mut(id) {
            runtime.held_clients.held.retain(|(n, _)| *n != number);
        }
    }

    /// The container's process ended while `waiting` waited: those that still do in a moment are closed.
    pub(crate) fn close_held(self: &Arc<Self>, id: &str, waiting: Vec<u64>) {
        if waiting.is_empty() {
            return;
        }
        let (engine, id) = (Arc::clone(self), id.to_owned());
        self.timers.after(LAST_ANSWER, move || {
            if let Some(runtime) = engine.lock().runtime.get_mut(&id) {
                for (number, end) in &runtime.held_clients.held {
                    if waiting.contains(number) {
                        end();
                    }
                }
            }
        });
    }
}

/// Closes a client's connection so that it reads an end and not a reset: the writing side first, then what it sent
/// that nobody will read is taken (a socket closed with bytes unread answers them with a reset).
pub(super) fn close_cleanly(client: &TcpStream) {
    let _ = client.shutdown(Shutdown::Write);
    let mut chunk = [0u8; 16 * 1024];
    // Bounded: a client that never stops sending is reset after a megabyte.
    for _ in 0..64 {
        match rustix::net::recv(client, &mut chunk, rustix::net::RecvFlags::DONTWAIT) {
            Ok((read, _)) if read > 0 => {}
            _ => break,
        }
    }
    let _ = client.shutdown(Shutdown::Both);
}
