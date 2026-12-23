//! The dial port: connections to published ports with no request on the control connection.
//!
//! A connection is a run of sessions. Each opens with one [`PortDial`] line naming a container and its port; the
//! agent connects to the address the last `firewall` policy publishes for that pair (and to nothing the policy
//! does not publish), writes [`DIAL_CONNECTED`], and copies both ways as frames (`frames`: the framework sometimes
//! loses a guest's half-close), until each way's end frame. Then the next line. A refusal is one `err` frame,
//! and the connection is closed. The engine opens these connections ahead of need and keeps them between
//! sessions: one may wait here, unread, for as long as the engine holds it. A connection's thread is its own;
//! the agent's lock is never taken. A session may instead be a process's stream (see `guest::PortDial`),
//! opened by the stream's hello, carried by [`crate::session`].

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_containers_proto::guest::{DIAL_CONNECTED, Frame, PortDial};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket, wire};
use rustix::net::RecvFlags;

use crate::link::{dial_opening, stream_session as stream_session_line};
use crate::linux::conn::Conn;
use crate::linux::net::dial::Dials;
use crate::linux::net::dialwait;
use crate::session::Framed;

/// How long connecting to the container's port may take.
const CONNECT: Duration = Duration::from_secs(5);
/// The send and receive buffers of a stream session's socket pair.
const PAIR_BUFFER: usize = 1 << 20;
/// The most read at once each way, and so the longest frame sent (under `frames::MAX_FRAME`).
const CHUNK: usize = 256 * 1024;

/// The first line, and the bytes after it; `None` if the connection ended first. `held` is what was read past
/// the previous session's end.
fn opening(conn: &Conn, mut held: Vec<u8>) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        if let Some((line, rest)) = dial_opening(&held) {
            return Some((line.to_vec(), rest.to_vec()));
        }
        let read = conn.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        held.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
}

/// What a session asks for, and where that is, if it may have it.
pub(crate) fn resolve(dials: &Dials, line: &[u8]) -> Result<(SocketAddr, PortDial), Fault> {
    let asked: PortDial = wire::decode(line).map_err(|_| {
        Fault::new(
            ErrorCode::Invalid,
            "a dial-port session must open with its container and port",
        )
    })?;
    match dials.target(&asked.container, asked.port) {
        Some(ip) => Ok((SocketAddr::new(ip, asked.port), asked)),
        None => Err(Fault::new(
            ErrorCode::NotFound,
            format!(
                "port {} of {} is not published",
                asked.port, asked.container
            ),
        )),
    }
}

fn refuse(conn: &Conn, fault: Fault) {
    if let Ok(line) = wire::encode(&Frame::Err { id: 0, fault }) {
        let _ = conn.write_all(&line);
    }
    conn.close();
}

/// Serves a stream straight on a session's frames, with the connection under them; whether it did.
pub(crate) type Direct = dyn Fn(&StreamTicket, &Framed<'_, Conn>, &Conn) -> bool + Send + Sync;

/// What serves a stream session's stream.
pub(crate) struct Streams {
    /// Given the handler's end of the session's socket pair, as a stream connection whose hello has been read,
    /// and the ticket (or why it is refused).
    pub(crate) paired: Box<dyn Fn(Conn, Result<StreamTicket, Fault>) + Send + Sync>,
    /// Serves the stream straight on the session's frames (with the connection under them, to cut it short),
    /// if its handler can take frames (an archive): whether it did.
    pub(crate) direct: Box<Direct>,
}

/// One stream session (see `guest::PortDial`): served straight on its frames when its handler can (an
/// archive); otherwise the stream's handler is given one end of a socket pair, on a thread of its own (it may
/// block for the stream's life), and the session's frames are carried to and from the other end. What was read
/// past the engine's end frame, if the session ended whole.
fn stream_session(
    conn: &Conn,
    rest: &[u8],
    ticket: Result<StreamTicket, Fault>,
    streams: &Arc<Streams>,
) -> Option<Vec<u8>> {
    if let Ok(ticket) = &ticket {
        let framed = Framed::new(conn, rest);
        if (streams.direct)(ticket, &framed, conn) {
            return framed.finish();
        }
    }
    let (local, theirs) = UnixStream::pair().ok()?;
    // Room for a frame's worth each way, so that bulk (an archive) moves in large pieces.
    for end in [&local, &theirs] {
        let _ = rustix::net::sockopt::set_socket_send_buffer_size(end, PAIR_BUFFER);
        let _ = rustix::net::sockopt::set_socket_recv_buffer_size(end, PAIR_BUFFER);
    }
    let handler = Conn::from_unix(theirs);
    let streams = Arc::clone(streams);
    std::thread::Builder::new()
        .name("session".into())
        .spawn(move || (streams.paired)(handler, ticket))
        .ok()?;
    crate::session::relay(conn, rest, &local)
}

/// One connection to the dial port, session after session, to its end.
pub(crate) fn serve(conn: Conn, dials: &Dials, streams: &Arc<Streams>) {
    let mut held = Vec::new();
    loop {
        let Some((line, rest)) = opening(&conn, held) else {
            return;
        };
        if let Some(ticket) = stream_session_line(&line) {
            match stream_session(&conn, &rest, ticket, streams) {
                Some(after) => {
                    held = after;
                    continue;
                }
                None => {
                    conn.close();
                    return;
                }
            }
        }
        let (to, asked) = match resolve(dials, &line) {
            Ok(asked) => asked,
            Err(fault) => return refuse(&conn, fault),
        };
        let connected = if asked.wait_ms > 0 {
            let waits = dials.begin(&asked.container);
            // The container runs, the policy still publishes this address for it, and the engine has not closed the
            // connection, as it does when it stops waiting.
            let wanted = || {
                let target = dials.target(&asked.container, asked.port);
                waits.wanted() && target == Some(to.ip()) && !conn.done_writing()
            };
            let connected = dialwait::connect(to, Duration::from_millis(asked.wait_ms), &wanted);
            dials.settled(&waits);
            connected
        } else {
            TcpStream::connect_timeout(&to, CONNECT)
                .map_err(|e| crate::linux::host(format!("connecting to {to}"), e))
        };
        let stream = match connected {
            Ok(stream) => stream,
            Err(fault) => return refuse(&conn, fault),
        };
        let _ = stream.set_nodelay(true);
        match carry(&conn, &stream, &rest) {
            Some(after) => held = after,
            None => {
                conn.close();
                return;
            }
        }
    }
}

/// Feeds the engine's frames to the container; at their end frame passes the half-close on and gives back what
/// came after it (the next session's line). `None` if the connection ended or failed first.
fn upward(conn: &Conn, container: &TcpStream, first: &[u8]) -> Option<Vec<u8>> {
    let mut frames = Deframer::new();
    let mut to_container = container;
    let mut buffer = vec![0u8; CHUNK];
    let mut data = first.to_vec();
    loop {
        let used = frames
            .feed(&data, |payload| to_container.write_all(payload))
            .ok()?
            .ok()?;
        if frames.ended() {
            let _ = container.shutdown(Shutdown::Write);
            return Some(data.split_off(used));
        }
        let read = conn.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        data.clear();
        data.extend_from_slice(buffer.get(..read).unwrap_or_default());
    }
}

/// The container's bytes back as frames, after the answer byte, and their end as the empty frame. What is
/// ready at once after a read goes in the same write (most replies are a frame and the end in one). Whether the
/// end frame was written.
fn downward(conn: &Conn, container: &TcpStream) -> bool {
    let mut chunk = vec![0u8; CHUNK];
    let mut out = Vec::with_capacity(CHUNK + 16);
    out.push(DIAL_CONNECTED);
    let mut from_container = container;
    loop {
        // A failed read ends the bytes as their end does.
        let read = from_container.read(&mut chunk).unwrap_or(0);
        push_frame(&mut out, chunk.get(..read).unwrap_or_default());
        let mut ended = read == 0;
        if !ended {
            match rustix::net::recv(container.as_fd(), &mut chunk, RecvFlags::DONTWAIT) {
                Ok((0, _)) => {
                    push_frame(&mut out, &[]);
                    ended = true;
                }
                Ok((more, _)) => push_frame(&mut out, chunk.get(..more).unwrap_or_default()),
                Err(_) => {}
            }
        }
        if conn.write_all(&out).is_err() {
            return false;
        }
        if ended {
            return true;
        }
        out.clear();
    }
}

/// One session's bytes both ways. The two directions share the two descriptors. Gives what was read past the
/// session's end if both ways ended with their end frame (the connection carries the next session); `None`
/// if not (it is closed).
fn carry(conn: &Conn, stream: &TcpStream, first: &[u8]) -> Option<Vec<u8>> {
    let outcome = std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let after = upward(conn, stream, first);
                if after.is_none() {
                    // The engine is gone: the container's side ends too, which ends the other direction.
                    let _ = stream.shutdown(Shutdown::Both);
                }
                after
            })
            .ok()?;
        let whole = downward(conn, stream);
        if !whole {
            // The engine's side cannot be written: it ends, which ends the other direction.
            conn.close();
        }
        up.join().ok().flatten().filter(|_| whole)
    });
    let _ = stream.shutdown(Shutdown::Both);
    outcome
}
