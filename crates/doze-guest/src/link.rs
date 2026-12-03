//! The agent's connections, as far as they can be described without a socket.
//!
//! There are two listeners. On the **control** one the engine speaks the guest protocol: a hello each way, then
//! NDJSON frames. It may be closed and opened again any number of times (the engine daemon exits when idle):
//! every new connection gets the agent's hello and `ready` again, and the events that happened while nobody was
//! connected. On the **stream** one each connection is one process's standard streams: its first line is a hello
//! that carries the process's [`StreamTicket`]; the agent answers with one line (its own hello, or an `err` frame
//! if it refuses, after which it closes); from then on the connection is raw bytes both ways (see
//! [`crate::stdcopy`] for how standard output and standard error share it).
//!
//! In the VM both are `AF_VSOCK` ports ([`CONTROL_PORT`], [`STREAM_PORT`]). On a Linux host, where the agent is
//! a child of the engine, they are Unix sockets, or the control one is the agent's standard input and output.
//! All of them are a [`Link`]. The console is not a channel any more: it carries the kernel's messages and the
//! agent's log lines, for a person.

use std::collections::VecDeque;
use std::io;

use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket, wire};

use crate::ids::check_ticket;

/// The vsock port of the control connection.
pub const CONTROL_PORT: u32 = 10_240;
/// The vsock port of stream connections.
pub const STREAM_PORT: u32 = 10_241;
/// The vsock port of connections to published ports, each opened with a `PortDial` line (the VM only).
pub const DIAL_PORT: u32 = 10_242;

/// Somewhere connections come from: a vsock port, a Unix socket, or (once) the agent's own standard streams.
pub trait Link {
    /// One connection.
    type Conn;

    /// Waits for the next connection. `None` means there will never be another (standard input reached its
    /// end), which for the control channel means the engine is gone for good.
    ///
    /// # Errors
    /// The listener failed.
    fn accept(&mut self) -> io::Result<Option<Self::Conn>>;
}

/// The longest hello a stream connection may open with. Longer, and the connection is refused unread.
pub const MAX_HELLO: usize = 1024;

/// Reads the first line of a stream connection: a hello with the protocol number and a ticket.
///
/// # Errors
/// Not a hello, another protocol number, no ticket, or a ticket that is not one by shape.
pub fn stream_hello(line: &[u8]) -> Result<StreamTicket, Fault> {
    let hello: Hello = wire::decode(line).map_err(|_| {
        Fault::new(
            ErrorCode::Invalid,
            "a stream connection must open with a hello",
        )
    })?;
    if hello.proto != GUEST_PROTO {
        let message = format!(
            "the agent speaks guest protocol {GUEST_PROTO}, the peer {}",
            hello.proto
        );
        return Err(Fault::new(ErrorCode::Protocol, message));
    }
    let ticket = hello.stream.ok_or_else(|| {
        Fault::new(
            ErrorCode::Invalid,
            "a stream connection's hello must carry a ticket",
        )
    })?;
    check_ticket(&ticket.0)?;
    Ok(ticket)
}

/// Where each published TCP port of each container is reached, for the dial port: the container's IPv4 address
/// when the policy has one for it (the `::` binding of a port names the same container), else its IPv6 one.
#[must_use]
pub fn dial_targets(
    published: &[doze_runspec::net::Published],
) -> std::collections::HashMap<(String, u16), std::net::IpAddr> {
    let mut targets = std::collections::HashMap::new();
    for binding in published
        .iter()
        .filter(|b| b.protocol == doze_runspec::Protocol::Tcp)
    {
        let key = (binding.container.clone(), binding.container_port);
        let better = targets
            .get(&key)
            .is_none_or(|held: &std::net::IpAddr| held.is_ipv6() && binding.container_ip.is_ipv4());
        if better {
            targets.insert(key, binding.container_ip);
        }
    }
    targets
}

/// Whether a dial-port session's first line opens a stream session (see `guest::PortDial`): a hello with a
/// stream ticket, and not a `PortDial` line. If so, the ticket, or why it is refused (as [`stream_hello`]).
#[must_use]
pub fn stream_session(line: &[u8]) -> Option<Result<StreamTicket, Fault>> {
    let hello: Hello = wire::decode(line).ok()?;
    hello.stream.as_ref()?;
    Some(stream_hello(line))
}

/// Splits what a dial-port connection has sent so far at the end of its first line: the line (without the
/// newline) and the client's bytes after it. `None` while the line is not whole; a line longer than
/// [`MAX_HELLO`] is given as it is, to be refused.
#[must_use]
pub fn dial_opening(held: &[u8]) -> Option<(&[u8], &[u8])> {
    match held.iter().position(|b| *b == b'\n') {
        Some(at) => Some((held.get(..at)?, held.get(at + 1..)?)),
        None if held.len() > MAX_HELLO => Some((held, &[])),
        None => None,
    }
}

/// The most events held for an engine that is away. An exit is about a hundred bytes; this is a busy day.
pub const MAX_PENDING: usize = 4096;

/// What the agent has to say on the control channel, whether or not anyone is there to hear it.
///
/// An **answer** belongs to a request, and so to the connection the request came on: with that connection gone
/// it is dropped. An **event** (an exit) belongs to the engine whoever is running as it at the time: with nobody
/// connected it is kept, in order, and delivered first thing on the next connection. This type is the keeping;
/// the writing is the caller's.
#[derive(Debug, Default)]
pub struct Outbox {
    connected: bool,
    pending: VecDeque<Vec<u8>>,
    dropped: u64,
}

impl Outbox {
    /// An outbox with nobody connected.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a connection is there.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// A connection opened: gives the events kept for it, oldest first, to be written after the greeting.
    pub fn connect(&mut self) -> Vec<Vec<u8>> {
        self.connected = true;
        self.pending.drain(..).collect()
    }

    /// The connection closed.
    pub fn disconnect(&mut self) {
        self.connected = false;
    }

    /// An event to send: gives it back if it should be written now, or keeps it if nobody is connected.
    pub fn event(&mut self, line: Vec<u8>) -> Option<Vec<u8>> {
        if self.connected {
            return Some(line);
        }
        self.keep(line);
        None
    }

    /// An event that was to be written and could not be (the connection broke under it): kept for the next
    /// connection, and the outbox is disconnected.
    pub fn unsent(&mut self, line: Vec<u8>) {
        self.connected = false;
        self.keep(line);
    }

    fn keep(&mut self, line: Vec<u8>) {
        self.pending.push_back(line);
        while self.pending.len() > MAX_PENDING {
            self.pending.pop_front();
            self.dropped += 1;
        }
    }

    /// How many events were thrown away because more than [`MAX_PENDING`] happened with nobody connected.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doze_runspec::Protocol;
    use doze_runspec::net::Published;

    fn hello(text: &str) -> Result<StreamTicket, Fault> {
        stream_hello(text.as_bytes())
    }

    #[test]
    fn a_dial_port_line_with_a_stream_hello_opens_a_stream_session() {
        let line = br#"{"proto":2,"peer":"engine","stream":"x-0123"}"#;
        assert_eq!(
            stream_session(line).unwrap().unwrap(),
            StreamTicket("x-0123".into())
        );
        assert!(
            stream_session(br#"{"container":"c1","port":80}"#).is_none(),
            "a port's line"
        );
        assert!(
            stream_session(br#"{"proto":2,"peer":"engine"}"#).is_none(),
            "no ticket: not a stream"
        );
        let other = stream_session(br#"{"proto":9,"peer":"engine","stream":"x-1"}"#).unwrap();
        assert_eq!(other.unwrap_err().code, ErrorCode::Protocol);
        assert!(stream_session(b"not json").is_none());
    }

    #[test]
    fn a_stream_opens_with_a_hello_that_carries_a_ticket() {
        assert_eq!(
            hello(r#"{"proto":2,"peer":"engine","stream":"t1"}"#).unwrap(),
            StreamTicket("t1".into())
        );
        let code = |text| hello(text).unwrap_err().code;
        assert_eq!(
            code(r#"{"proto":2,"peer":"engine"}"#),
            ErrorCode::Invalid,
            "no ticket"
        );
        assert_eq!(
            code(r#"{"proto":1,"peer":"engine","stream":"t1"}"#),
            ErrorCode::Protocol,
            "an engine of guest protocol 1 is refused"
        );
        assert_eq!(
            code(r#"{"proto":2,"peer":"engine","stream":"a b"}"#),
            ErrorCode::Invalid,
            "not a ticket"
        );
        assert_eq!(
            code(r#"{"proto":2,"peer":"engine","stream":"../x"}"#),
            ErrorCode::Invalid
        );
        assert_eq!(
            code(r#"{"id":1,"op":"stats"}"#),
            ErrorCode::Invalid,
            "a request is not a hello"
        );
        for garbage in [
            "",
            "GET / HTTP/1.1",
            "\u{0}\u{1}\u{2}",
            "{",
            "[]",
            "null",
            "\"t1\"",
        ] {
            assert_eq!(code(garbage), ErrorCode::Invalid, "{garbage:?}");
        }
    }

    #[test]
    fn events_wait_for_an_engine_and_answers_do_not() {
        let mut outbox = Outbox::new();
        assert!(!outbox.is_connected());
        assert_eq!(
            outbox.event(b"exit 1\n".to_vec()),
            None,
            "nobody there: kept"
        );
        assert_eq!(outbox.event(b"exit 2\n".to_vec()), None);
        assert_eq!(
            outbox.connect(),
            [b"exit 1\n".to_vec(), b"exit 2\n".to_vec()],
            "delivered in order"
        );
        assert_eq!(
            outbox.event(b"exit 3\n".to_vec()),
            Some(b"exit 3\n".to_vec()),
            "someone there: write it now"
        );
        // The write failed: the event is not lost, and the next connection gets it once.
        outbox.unsent(b"exit 3\n".to_vec());
        assert!(!outbox.is_connected());
        outbox.disconnect();
        assert_eq!(outbox.event(b"exit 4\n".to_vec()), None);
        assert_eq!(
            outbox.connect(),
            [b"exit 3\n".to_vec(), b"exit 4\n".to_vec()]
        );
        assert_eq!(outbox.connect(), Vec::<Vec<u8>>::new());
    }

    fn published(
        container: &str,
        host_ip: &str,
        ip: &str,
        port: u16,
        protocol: Protocol,
    ) -> Published {
        Published {
            container: container.into(),
            host_ip: host_ip.parse().unwrap(),
            host_port: 8080,
            protocol,
            container_ip: ip.parse().unwrap(),
            container_port: port,
        }
    }

    #[test]
    fn the_dial_port_reaches_what_the_policy_publishes_and_nothing_else() {
        let policy = [
            published("web", "::", "fd00::2", 80, Protocol::Tcp),
            published("web", "0.0.0.0", "172.17.0.2", 80, Protocol::Tcp),
            published("web", "0.0.0.0", "172.17.0.2", 53, Protocol::Udp),
            published("db", "127.0.0.1", "172.17.0.3", 5432, Protocol::Tcp),
            published("v6", "::", "fd00::4", 81, Protocol::Tcp),
        ];
        let targets = dial_targets(&policy);
        assert_eq!(targets.len(), 3);
        let at = |c: &str, p: u16| targets.get(&(c.to_owned(), p)).map(ToString::to_string);
        assert_eq!(
            at("web", 80).as_deref(),
            Some("172.17.0.2"),
            "IPv4 first, in any order"
        );
        assert_eq!(at("db", 5432).as_deref(), Some("172.17.0.3"));
        assert_eq!(at("v6", 81).as_deref(), Some("fd00::4"));
        assert_eq!(at("web", 53), None, "UDP is not dialled here");
        assert_eq!(at("web", 443), None);
        assert!(dial_targets(&[]).is_empty());
    }

    #[test]
    fn a_dial_port_line_is_split_from_the_clients_bytes() {
        assert_eq!(dial_opening(b"{\"container\":\"w\""), None);
        assert_eq!(
            dial_opening(b"{}\nGET / HTTP/1.0\r\n"),
            Some((&b"{}"[..], &b"GET / HTTP/1.0\r\n"[..]))
        );
        assert_eq!(dial_opening(b"{}\n"), Some((&b"{}"[..], &b""[..])));
        let long = vec![b'x'; MAX_HELLO + 1];
        assert_eq!(dial_opening(&long), Some((&long[..], &b""[..])));
    }

    #[test]
    fn a_very_long_absence_keeps_the_latest_events_and_counts_the_rest() {
        let mut outbox = Outbox::new();
        for n in 0..MAX_PENDING + 10 {
            outbox.event(n.to_string().into_bytes());
        }
        assert_eq!(outbox.dropped(), 10);
        let kept = outbox.connect();
        assert_eq!(kept.len(), MAX_PENDING);
        assert_eq!(kept.first().unwrap(), b"10");
        assert_eq!(
            kept.last().unwrap(),
            (MAX_PENDING + 9).to_string().as_bytes()
        );
    }
}
