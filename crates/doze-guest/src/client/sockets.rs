//! The engine's side of a container's connection to the engine's socket: wait for the agent to say that one
//! arrived, then open the stream connection that is it.

use std::io::Write;
use std::os::unix::net::UnixStream;

use doze_containers_proto::guest::Frame;
use doze_containers_proto::{Fault, GUEST_PROTO, Hello, StreamTicket, wire};
use doze_session::unix::read;

use super::{Client, gone};

impl Client {
    /// Waits for the next `socket-connection` event and takes it: the socket's host path, the ticket, and
    /// the container when the agent could tell.
    ///
    /// # Errors
    /// The wait timed out, or the control connection closed.
    pub fn socket_connection(&mut self) -> Result<(String, StreamTicket, Option<String>), Fault> {
        self.until("a connection to the engine's socket", |client| {
            !client.socket_connections.is_empty()
        })?;
        Ok(self.socket_connections.remove(0))
    }

    /// Opens the stream connection for a `socket-connection` event's ticket: what the container's program
    /// writes is read here, what is written here it reads, with half-close both ways.
    ///
    /// # Errors
    /// The agent's refusal (nothing waits under the ticket any more), or the connection failed.
    pub fn claim(&mut self, ticket: &StreamTicket) -> Result<UnixStream, Fault> {
        let what = "opening the stream connection of an engine-socket connection";
        let mut conn = UnixStream::connect(&self.streams).map_err(|e| gone(what, e))?;
        let hello = Hello {
            proto: GUEST_PROTO,
            peer: "engine".to_owned(),
            version: String::new(),
            stream: Some(ticket.clone()),
        };
        conn.write_all(&wire::encode(&hello)?)
            .map_err(|e| gone(what, e))?;
        // The answer is one line; nothing after its newline is ours to take here.
        let mut answer = Vec::new();
        let mut byte = [0u8; 1];
        while byte != *b"\n" {
            if read(&conn, &mut byte).map_err(|e| gone(what, e))? == 0 {
                return Err(gone(what, "the agent closed the connection"));
            }
            answer.extend_from_slice(&byte);
        }
        if let Ok(Frame::Err { fault, .. }) = wire::decode::<Frame>(&answer) {
            return Err(fault);
        }
        Ok(conn)
    }
}
