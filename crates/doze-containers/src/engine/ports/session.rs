//! A published port's connection carried as a session on the agent's dial port: the client's bytes as frames
//! one way, the agent's answer and the container's frames the other. In windows (`doze_session`), like every session: a
//! client that does not read what a container sends it stops its own connection, and not the VM's.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

use doze_containers_proto::guest::{DIAL_CONNECTED, Frame};
use doze_containers_proto::{ErrorCode, Fault};

use super::copy::read_again;
use crate::agent::{Duplex, PortSession};
use crate::engine::fault;
use crate::framed::Framed;

/// The most read at once each way.
const CHUNK: usize = 256 * 1024;
/// How long a write to the client may wait before the session gets a thread that reads it meanwhile. A timeout, because
/// macOS ignores `MSG_DONTWAIT` on a send, and the socket is shared with the thread that reads the client.
const AT_ONCE: Duration = Duration::from_millis(1);

/// Carries a connection as a session on the agent's dial port (vsock, no request per connection), both
/// directions at once, each as frames; a session that ended whole gives its connection back for the next. `sent_first` is
/// how many of the client's bytes went with the session's line. `connected` is told once the agent has answered, which it
/// does with the program's first bytes; `sent` each time the client has sent something.
pub(super) fn carry_session(
    client: &TcpStream,
    (session, windows): PortSession,
    sent_first: usize,
    (connected, sent): (&dyn Fn(), &(dyn Fn() + Sync)),
) -> Result<(), Fault> {
    let lost = |e| fault(ErrorCode::Host, format!("the agent's dial port: {e}"));
    let session = Framed::port(session, windows, sent_first);
    let mut to_agent = session.split().map_err(lost)?;
    let whole = &session;
    std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .name("relay-up".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || {
                if !frames_up(client, whole, &mut *to_agent, sent) {
                    // The client's side failed: the session ends, and the agent's side with it.
                    whole.cut();
                }
            });
        if up.is_err() {
            return Err(fault(ErrorCode::Internal, "no thread for a published port"));
        }
        let down = frames_down(&session, client, connected);
        if !matches!(down, Ok(true)) {
            // Refused, or the agent's side ended first: the client's ends too, which ends the other direction.
            // Nobody reads the session any more, so it is cut and not left to fill.
            session.cut();
            super::close_cleanly(client);
        }
        down.map(drop)
    })
}

/// What the client has sent and is there to be read now, without waiting.
pub(super) fn ready(client: &TcpStream) -> Vec<u8> {
    let mut chunk = vec![0u8; 64 * 1024];
    match rustix::net::recv(client, &mut chunk, rustix::net::RecvFlags::DONTWAIT) {
        Ok((read, _)) => {
            chunk.truncate(read);
            chunk
        }
        Err(_) => Vec::new(),
    }
}

/// The client's bytes to the agent as frames, and their end as the empty frame. Whether that end was written.
fn frames_up(
    client: &TcpStream,
    whole: &Framed,
    session: &mut dyn Duplex,
    sent: &(dyn Fn() + Sync),
) -> bool {
    let mut chunk = vec![0u8; CHUNK];
    let mut from = client;
    loop {
        match read_again(&mut from, &mut chunk) {
            Ok(0) => {
                session.close_write();
                return true;
            }
            Ok(n) => {
                sent();
                let mut rest = chunk.get(..n).unwrap_or_default();
                while !rest.is_empty() {
                    let Some(room) = whole.room(super::gone::LOOK, &|| !super::gone::gone(client))
                    else {
                        return false;
                    };
                    let (now, later) = rest.split_at(room.min(rest.len()));
                    if session.write_all(now).is_err() {
                        return false;
                    }
                    rest = later;
                }
            }
            Err(_) => return false,
        }
    }
}

/// The agent's answer, then the container's frames to the client until the end frame, then the client's
/// half-close. `Ok(true)` if the session's direction ended whole; `Err` with the agent's refusal.
#[allow(clippy::print_stderr)] // WHY: a connection cut short by bad frames is closed; the daemon's log says why
fn frames_down(session: &Framed, client: &TcpStream, connected: &dyn Fn()) -> Result<bool, Fault> {
    let gone = |_| fault(ErrorCode::Host, "the agent closed the dial-port connection");
    if let Some(line) = session.answer(DIAL_CONNECTED).map_err(gone)? {
        return Err(refusal(&line));
    }
    connected();
    let mut from = session.split().map_err(gone)?;
    let mut manner = Manner::Plain;
    let mut chunk = vec![0u8; CHUNK];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => {
                let _ = client.shutdown(Shutdown::Write);
                return Ok(true);
            }
            Ok(n) => {
                let bytes = chunk.get(..n).unwrap_or_default();
                if !to_client(session, client, bytes, &mut manner) {
                    return Ok(false);
                }
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    eprintln!("a published port's connection: {e}");
                }
                return Ok(false);
            }
        }
    }
}

/// How the client is written to.
enum Manner {
    /// The connection holds all the agent may send: a wait for the client harms nobody.
    Plain,
    /// More may come: the client's socket has the timeout [`AT_ONCE`].
    Brief,
    /// A thread reads the session meanwhile: a wait may be long.
    Ahead,
}

/// All of `bytes` to the client; whether it took them. A client that takes them at once costs no thread; before this waits
/// for one for long, somebody else must read the session.
fn to_client(session: &Framed, client: &TcpStream, bytes: &[u8], manner: &mut Manner) -> bool {
    let mut to = client;
    if matches!(manner, Manner::Plain) && session.must_be_read() {
        if client.set_write_timeout(Some(AT_ONCE)).is_err() {
            return false;
        }
        *manner = Manner::Brief;
    }
    if !matches!(manner, Manner::Brief) {
        return to.write_all(bytes).is_ok();
    }
    let took = to.write(bytes).unwrap_or(0);
    let rest = bytes.get(took..).unwrap_or_default();
    if rest.is_empty() {
        return true;
    }
    *manner = Manner::Ahead;
    client.set_write_timeout(None).is_ok() && session.read_ahead() && to.write_all(rest).is_ok()
}

/// The agent's `err` line as the fault it says.
fn refusal(line: &[u8]) -> Fault {
    match doze_containers_proto::wire::decode::<Frame>(line) {
        Ok(Frame::Err { fault, .. }) => fault,
        _ => fault(
            ErrorCode::Host,
            "the agent's answer on the dial port was not one",
        ),
    }
}

#[cfg(test)]
mod tests;
