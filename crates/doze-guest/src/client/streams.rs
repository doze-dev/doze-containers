//! The client's stream connections: one per process attached to.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Sender;
use std::time::Duration;

use doze_containers_proto::guest::{Answer, Frame, Op};
use doze_containers_proto::wire;
use doze_containers_proto::{Fault, GUEST_PROTO, Hello, StreamTicket};
use doze_runspec::RunPlan;

use super::{Attach, Client, Incoming, gone};
use crate::datagram::Framed;
use crate::stdcopy::{self, Channel};

/// Reads one line, a byte at a time (it must not read past the newline: what follows is not ours to buffer).
fn read_line(from: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() < wire::MAX_LINE {
        if from.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if byte == *b"\n" {
            return Ok(line);
        }
        line.extend_from_slice(&byte);
    }
    Err(io::ErrorKind::InvalidData.into())
}

/// Copies a stream connection's output into the client's queue until it ends.
fn pump(mut from: UnixStream, ticket: String, how: Attach, to: &Sender<Incoming>) {
    let mut decoder = stdcopy::Decoder::new();
    let mut buffer = vec![0u8; 256 * 1024];
    // Never asleep in a read for longer than this without looking again: see `super::LOOK_AGAIN`.
    let _ = from.set_read_timeout(Some(super::LOOK_AGAIN));
    loop {
        let read = match from.read(&mut buffer) {
            Err(e) if super::only_waiting(&e) => continue,
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let chunk = buffer.get(..read).unwrap_or_default();
        let mut pieces: Vec<(Channel, Vec<u8>, u64)> = Vec::new();
        let mut take = |channel: Channel, bytes: &[u8]| {
            let kept = if how.keep { bytes.to_vec() } else { Vec::new() };
            pieces.push((channel, kept, u64::try_from(bytes.len()).unwrap_or(0)));
        };
        if how.tty {
            take(Channel::Stdout, chunk);
        } else {
            decoder.push(chunk, take);
        }
        for (channel, bytes, count) in pieces {
            if to
                .send(Incoming::Output {
                    ticket: ticket.clone(),
                    channel,
                    bytes,
                    count,
                })
                .is_err()
            {
                return;
            }
        }
    }
    let _ = to.send(Incoming::End { ticket });
}

impl Client {
    /// Opens a stream connection for `ticket`: sends the hello that carries it, reads the agent's one line of
    /// answer, and from then on collects the stream's output.
    ///
    /// # Errors
    /// The agent refused the ticket (unknown, in use, ended), or the connection failed.
    pub fn attach(&mut self, ticket: &StreamTicket, how: Attach) -> Result<(), Fault> {
        let what = "opening a stream connection";
        let mut conn = UnixStream::connect(&self.streams).map_err(|e| gone(what, e))?;
        let hello = Hello {
            proto: GUEST_PROTO,
            peer: "engine".to_owned(),
            version: String::new(),
            stream: Some(ticket.clone()),
        };
        conn.write_all(&wire::encode(&hello)?)
            .map_err(|e| gone(what, e))?;
        let answer = read_line(&mut conn).map_err(|e| gone(what, e))?;
        if let Ok(Frame::Err { fault, .. }) = wire::decode::<Frame>(&answer) {
            return Err(fault);
        }
        wire::decode::<Hello>(&answer)
            .map_err(|_| gone(what, "the agent's answer was not a hello"))?;
        let reader = conn.try_clone().map_err(|e| gone(what, e))?;
        self.writers.insert(ticket.0.clone(), conn);
        self.output.entry(ticket.0.clone()).or_default().ended = false;
        let (name, to) = (ticket.0.clone(), self.sender.clone());
        std::thread::spawn(move || pump(reader, name, how, &to));
        Ok(())
    }

    /// `dial`, then the stream connection for it: a TCP connection to `port` of `container`, as a socket of
    /// the caller's. What is written goes to the container's server, what it sends is read; shutting down the
    /// writing side is passed on as the end of the request, and the answer still arrives.
    ///
    /// # Errors
    /// The agent's fault (nothing listens, the container is not running), or the connection failed.
    pub fn dial(
        &mut self,
        container: &str,
        port: u16,
        ticket: &StreamTicket,
    ) -> Result<UnixStream, Fault> {
        self.dialled(container, port, ticket, (None, 0))
    }

    /// `dial` with `wait_ms`: the agent keeps connecting until the port listens or `wait_ms` has passed, and
    /// the stream connection's answer says which. Gives the connection, or the agent's fault.
    ///
    /// # Errors
    /// The port did not listen in time (the agent's last refusal), or the connection failed.
    pub fn dial_within(
        &mut self,
        container: &str,
        port: u16,
        ticket: &StreamTicket,
        wait_ms: u64,
    ) -> Result<UnixStream, Fault> {
        let patience = self.patience;
        self.patience = patience.max(std::time::Duration::from_millis(wait_ms + 3000));
        let dialled = self.dialled(container, port, ticket, (None, wait_ms));
        self.patience = patience;
        dialled
    }

    /// `dial` with `"protocol":"udp"`, then the stream connection for it: a UDP socket in the guest connected
    /// to `port` of `container`, as something that sends and receives whole datagrams (each travels with a
    /// two-byte length before it; see [`crate::datagram`]).
    ///
    /// # Errors
    /// The agent's fault (the container is not running), or the connection failed.
    pub fn dial_udp(
        &mut self,
        container: &str,
        port: u16,
        ticket: &StreamTicket,
    ) -> Result<Framed<UnixStream>, Fault> {
        self.dialled(container, port, ticket, (Some("udp"), 0))
            .map(Framed::new)
    }

    fn dialled(
        &mut self,
        container: &str,
        port: u16,
        ticket: &StreamTicket,
        (protocol, wait_ms): (Option<&str>, u64),
    ) -> Result<UnixStream, Fault> {
        let op = Op::Dial {
            container: container.to_owned(),
            port,
            address: None,
            stdio: ticket.clone(),
            protocol: protocol.map(str::to_owned),
            wait_ms,
        };
        self.call(op)?;
        let what = "opening the stream connection of a dial";
        let mut conn = UnixStream::connect(&self.streams).map_err(|e| gone(what, e))?;
        let hello = Hello {
            proto: GUEST_PROTO,
            peer: "engine".to_owned(),
            version: String::new(),
            stream: Some(ticket.clone()),
        };
        conn.write_all(&wire::encode(&hello)?)
            .map_err(|e| gone(what, e))?;
        // The agent answers the hello at once; one that never does is reported, not waited on for ever.
        let _ = conn.set_read_timeout(Some(self.patience));
        let answer = read_line(&mut conn).map_err(|e| gone(what, e))?;
        let _ = conn.set_read_timeout(None);
        if let Ok(Frame::Err { fault, .. }) = wire::decode::<Frame>(&answer) {
            return Err(fault);
        }
        Ok(conn)
    }

    /// `start`, then attach to the new process's stream.
    ///
    /// # Errors
    /// The agent's fault for either.
    pub fn start(
        &mut self,
        container: &str,
        plan: RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        let how = Attach::new(plan.process.tty);
        let op = Op::Start {
            container: container.to_owned(),
            plan: Some(Box::new(plan)),
            stop_signal: 15,
            stop_secs: 10,
            stdio: stdio.clone(),
        };
        self.started(op, stdio, how)
    }

    /// `exec`, then attach to the new process's stream.
    ///
    /// # Errors
    /// The agent's fault for either.
    pub fn exec(
        &mut self,
        container: &str,
        plan: RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        let how = Attach::new(plan.process.tty);
        let op = Op::Exec {
            container: container.to_owned(),
            plan: Some(Box::new(plan)),
            stdio: stdio.clone(),
        };
        self.started(op, stdio, how)
    }

    fn started(&mut self, op: Op, stdio: &StreamTicket, how: Attach) -> Result<u32, Fault> {
        match self.call(op)? {
            Answer::Started { pid } => self.attach(stdio, how).map(|()| pid),
            other => Err(gone(
                "starting a process",
                format!("an unexpected answer: {other:?}"),
            )),
        }
    }

    /// Sends bytes to a process's standard input, over its stream connection.
    ///
    /// # Errors
    /// The stream is not attached to, or the connection failed.
    pub fn input(&mut self, ticket: &StreamTicket, bytes: &[u8]) -> Result<(), Fault> {
        let conn = self
            .writers
            .get_mut(&ticket.0)
            .ok_or_else(|| gone("standard input", "no stream connection"))?;
        conn.write_all(bytes).map_err(|e| gone("standard input", e))
    }

    /// Closes a process's standard input: the writing half of its stream connection. Its output goes on.
    ///
    /// # Errors
    /// The stream is not attached to.
    pub fn close_input(&mut self, ticket: &StreamTicket) -> Result<(), Fault> {
        let conn = self
            .writers
            .get(&ticket.0)
            .ok_or_else(|| gone("standard input", "no stream connection"))?;
        conn.shutdown(Shutdown::Write)
            .map_err(|e| gone("closing standard input", e))
    }

    /// Closes the control connection and every stream connection, as an engine that exits does. The client is
    /// of no further use; a new one is made to come back.
    pub fn close(&mut self) {
        // Shutting a socket down wakes the thread that reads it, which then lets go of its copy; only when
        // every copy is closed does the other end see this one as gone, as it would a process that exited.
        let _ = self.control.shutdown(Shutdown::Both);
        for conn in std::mem::take(&mut self.writers).into_values() {
            let _ = conn.shutdown(Shutdown::Both);
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    /// Closes a stream connection altogether, as an engine that goes away does.
    pub fn detach(&mut self, ticket: &StreamTicket) {
        if let Some(conn) = self.writers.remove(&ticket.0) {
            let _ = conn.shutdown(Shutdown::Both);
        }
    }
}
