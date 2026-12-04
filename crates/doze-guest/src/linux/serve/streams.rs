//! The stream port and the dial port: each connection's hello, then the process, dialled connection, socket
//! connection or archive its ticket names.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use doze_containers_proto::guest::Frame;
use doze_containers_proto::wire;
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket};

use crate::link::{Link, MAX_HELLO, stream_hello};
use crate::linux::archive::Transfers;
use crate::linux::conn::{Conn, Listener};
use crate::linux::hostsock::Sockets;
use crate::linux::net::Dials;
use crate::linux::stream::Registry;

/// The first line of a stream connection, read a byte at a time: nothing after the newline is ours to take.
fn first_line(conn: &Conn) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() <= MAX_HELLO {
        if conn.read(&mut byte).ok()? == 0 {
            return None;
        }
        if byte == *b"\n" {
            return Some(line);
        }
        line.extend_from_slice(&byte);
    }
    None
}

/// How long a stream connection may take to say which stream it is.
const HELLO_WITHIN: Duration = Duration::from_secs(10);

/// The handlers of stream connections, by what a ticket names.
#[derive(Clone)]
pub(super) struct Handlers {
    registry: Registry,
    dials: Dials,
    sockets: Sockets,
    transfers: Transfers,
}

impl Handlers {
    pub(super) fn of(
        registry: Registry,
        (dials, sockets, transfers): (Dials, Sockets, Transfers),
    ) -> Self {
        Self {
            registry,
            dials,
            sockets,
            transfers,
        }
    }
}

/// One stream connection of the stream port: its hello, then [`serve_stream`].
fn stream(conn: Conn, handlers: &Handlers) {
    conn.read_within(Some(HELLO_WITHIN));
    let ticket = match first_line(&conn) {
        Some(line) => stream_hello(&line),
        None => Err(Fault::new(
            ErrorCode::Invalid,
            "a stream connection must open with a hello",
        )),
    };
    conn.read_within(None);
    serve_stream(conn, ticket, handlers);
}

/// The agent's hello on a stream connection.
fn stream_greeting() -> Hello {
    Hello {
        proto: GUEST_PROTO,
        peer: "agent".to_owned(),
        version: String::new(),
        stream: None,
    }
}

/// A stream connection whose hello has been read (on the stream port, or a stream session's handler end): the
/// process its ticket names, or a refusal in one line.
fn serve_stream(conn: Conn, ticket: Result<StreamTicket, Fault>, handlers: &Handlers) {
    let Handlers {
        registry,
        dials,
        sockets,
        transfers,
    } = handlers;
    let greeting = wire::encode(&stream_greeting()).unwrap_or_default();
    // A connection dialled into a container is not a process's stream: it is copied both ways as it is.
    if let Ok(ticket) = &ticket
        && dials.holds(&ticket.0)
        && dials.serve(&ticket.0, &conn, &greeting)
    {
        return;
    }
    // Nor is a connection a container made to the engine's socket.
    if let Ok(ticket) = &ticket
        && sockets.holds(&ticket.0)
        && sockets.serve(&ticket.0, &conn, &greeting)
    {
        return;
    }
    // Nor is an archive of a container's files, out or in.
    if let Ok(ticket) = &ticket
        && transfers.holds(&ticket.0)
        && transfers.serve(&ticket.0, &conn, &greeting)
    {
        return;
    }
    let found = ticket.and_then(|ticket| {
        let held = registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&ticket.0)
            .cloned();
        held.ok_or_else(|| {
            Fault::new(
                ErrorCode::NotFound,
                "no process has that stream, or its output has been delivered",
            )
        })
    });
    let refused = match found {
        Ok(stream) => match conn.try_clone() {
            Ok(spare) => stream
                .attach(conn, &greeting)
                .err()
                .map(|fault| (spare, fault)),
            Err(_) => return,
        },
        Err(fault) => Some((conn, fault)),
    };
    if let Some((conn, fault)) = refused {
        if let Ok(line) = wire::encode(&Frame::Err { id: 0, fault }) {
            let _ = conn.write_all(&line);
        }
        conn.close();
    }
}

/// Takes stream connections (and dial-port ones) for as long as there are any, each on a thread of its own.
pub(super) fn accept_streams(
    (mut streams, dial): (Listener, Option<Listener>),
    handlers: Handlers,
) {
    if let Some(port) = dial {
        let (serving, transfers) = (handlers.clone(), handlers.transfers.clone());
        let greeting = wire::encode(&stream_greeting()).unwrap_or_default();
        let sessions = Arc::new(crate::linux::net::Streams {
            paired: Box::new(move |conn, ticket| serve_stream(conn, ticket, &serving)),
            direct: Box::new(move |ticket, framed, under| {
                transfers.holds(&ticket.0)
                    && transfers.serve_over(&ticket.0, framed, under, &greeting)
            }),
        });
        accept_dials(port, handlers.dials.clone(), sessions);
    }
    std::thread::spawn(move || {
        loop {
            match streams.accept() {
                Ok(Some((_, conn))) => {
                    let handlers = handlers.clone();
                    let _ = std::thread::Builder::new().spawn(move || stream(conn, &handlers));
                }
                Ok(None) => return,
                // Out of descriptors or memory, or a connection gone before it was taken: the port stays. (It
                // used to end here, and with it every stream connection to come.)
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
}

/// Takes dial-port connections, each on a thread of its own (it copies for as long as the connection lasts).
fn accept_dials(mut port: Listener, dials: Dials, sessions: Arc<crate::linux::net::Streams>) {
    std::thread::spawn(move || {
        loop {
            match port.accept() {
                Ok(Some((_, conn))) => {
                    let (dials, sessions) = (dials.clone(), Arc::clone(&sessions));
                    let _ = std::thread::Builder::new()
                        .stack_size(256 * 1024)
                        .spawn(move || crate::linux::net::serve_dial_port(conn, &dials, &sessions));
                }
                Ok(None) => return,
                // Out of descriptors or memory, or a connection gone before it was taken: the port stays.
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
}
