//! Reading a Unix socket to its end in a test, and a container's connection to the engine's socket.

use std::io::Read;
use std::os::unix::net::UnixStream;

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::Event;

use super::{PATIENCE, World};
use crate::agent::AgentEvent;

/// What `stream` carries up to its end, each read waited for with [`crate::readable::wait`] for at most
/// [`PATIENCE`]; past it the test fails and says `what` it waited for.
///
/// Not `read_to_end`: a relay (`doze_guest::session::relay`) and `Framed::unix` end a direction with a
/// half-close, which a blocking read on macOS can sleep through (`crate::readable` has the measurements).
pub fn read_to_end(stream: &UnixStream, what: &str) -> Vec<u8> {
    let (mut got, mut chunk) = (Vec::new(), [0u8; 4096]);
    loop {
        match crate::readable::wait(stream, Some(PATIENCE)) {
            Ok(true) => {}
            Ok(false) => panic!("no end within {PATIENCE:?}: {what}"),
            Err(e) => panic!("{what}: {e}"),
        }
        match (&mut &*stream).read(&mut chunk) {
            Ok(0) => return got,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
            // Readable, then nothing there (a read timeout set by the test, a signal): wait again.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => panic!("{what}: {e}"),
        }
    }
}

impl World {
    /// A program in a container connected to the engine's socket. Gives the agent's end of the session the
    /// engine opens for it once [`World::announce`]d: the test speaks the agent's part itself, in frames (the
    /// program's bytes as frames, its end as the end frame), with no relay of the fake guest's in between.
    pub fn socket_connection(&self, ticket: &str) -> UnixStream {
        let (agent, engine) = UnixStream::pair().unwrap();
        self.state
            .lock()
            .unwrap()
            .waiting
            .insert(ticket.to_owned(), engine);
        agent
    }

    /// The agent's `socket-connection` event for a connection made with [`World::socket_connection`].
    pub fn announce(&self, ticket: &str) {
        let event = Event::SocketConnection {
            socket: "/var/run/docker.sock".to_owned(),
            stdio: StreamTicket(ticket.to_owned()),
            container: None,
        };
        if let Some(events) = &self.state.lock().unwrap().events {
            let _ = events.send(AgentEvent::Guest(event));
        }
    }
}
