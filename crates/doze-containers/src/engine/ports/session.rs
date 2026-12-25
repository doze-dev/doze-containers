//! A published port's connection carried as a session on the agent's dial port: the client's bytes as frames
//! one way, the agent's answer and the container's frames the other.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::unix::net::UnixStream;

use doze_containers_proto::frames::{Deframer, header, push_frame};
use doze_containers_proto::guest::{DIAL_CONNECTED, Frame};
use doze_containers_proto::{ErrorCode, Fault};

use super::copy::read_again;
use crate::engine::fault;
use crate::handover::Handed;

/// Carries a connection as a session on the agent's dial port (vsock, no request per connection), both
/// directions at once, each as frames; a session that ended whole is given back for the next connection. `connected`
/// is told once the agent has answered, which it does with the program's first bytes; `sent` each time the client has sent
/// something.
pub(super) fn carry_session(
    client: &TcpStream,
    session: Handed,
    early: &[u8],
    (connected, sent): (&dyn Fn(), &(dyn Fn() + Sync)),
) -> Result<(), Fault> {
    let conn = session.stream();
    let (up, down) = std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .name("relay-up".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let whole = frames_up(client, conn, early, sent);
                if !whole {
                    // The client's side failed: the session ends, and the agent's side with it.
                    let _ = conn.shutdown(Shutdown::Both);
                }
                whole
            });
        let Ok(up) = up else {
            return (
                false,
                Err(fault(ErrorCode::Internal, "no thread for a published port")),
            );
        };
        let down = frames_down(conn, client, connected);
        if !matches!(down, Ok(true)) {
            // Refused, or the agent's side ended first: the client's ends too, which ends the other direction.
            super::close_cleanly(client);
        }
        (up.join().unwrap_or(false), down)
    });
    match down {
        Ok(true) if up => session.give_back(),
        Ok(_) => {}
        Err(why) => return Err(why),
    }
    Ok(())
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

/// The client's bytes to the agent as frames (what came before the session, `early`, first), and their end as
/// the empty frame. Whether that end was written.
fn frames_up(
    client: &TcpStream,
    conn: &UnixStream,
    early: &[u8],
    sent: &(dyn Fn() + Sync),
) -> bool {
    let mut out = conn;
    let mut chunk = vec![0u8; 4 + 256 * 1024];
    let mut from = client;
    if !early.is_empty() {
        let mut first = Vec::with_capacity(early.len() + 4);
        push_frame(&mut first, early);
        if out.write_all(&first).is_err() {
            return false;
        }
    }
    loop {
        let read = match read_again(&mut from, chunk.get_mut(4..).unwrap_or_default()) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if read > 0 {
            sent();
        }
        if let Some(head) = chunk.get_mut(..4) {
            head.copy_from_slice(&header(u32::try_from(read).unwrap_or(0)));
        }
        if out
            .write_all(chunk.get(..4 + read).unwrap_or_default())
            .is_err()
        {
            return false;
        }
        if read == 0 {
            return true;
        }
    }
}

/// The agent's answer, then the container's frames to the client until the end frame, then the client's
/// half-close. `Ok(true)` if the session's direction ended whole; `Err` with the agent's refusal.
#[allow(clippy::print_stderr)] // WHY: a connection cut short by bad frames is closed; the daemon's log says why
fn frames_down(conn: &UnixStream, client: &TcpStream, connected: &dyn Fn()) -> Result<bool, Fault> {
    let mut chunk = vec![0u8; 256 * 1024];
    let mut frames = Deframer::new();
    let (mut from, mut to) = (conn, client);
    let mut answered = false;
    loop {
        let read = match read_again(&mut from, &mut chunk) {
            Ok(0) | Err(_) if !answered => {
                return Err(fault(
                    ErrorCode::Host,
                    "the agent closed the dial-port connection",
                ));
            }
            Ok(0) | Err(_) => return Ok(false),
            Ok(n) => n,
        };
        let mut data = chunk.get(..read).unwrap_or_default();
        if !answered {
            match data.split_first() {
                Some((&DIAL_CONNECTED, rest)) => data = rest,
                _ => return Err(refusal(from, data)),
            }
            answered = true;
            connected();
        }
        match frames.feed(data, |payload| to.write_all(payload)) {
            Ok(Ok(used)) if frames.ended() => {
                let _ = client.shutdown(Shutdown::Write);
                // Nothing may follow the end before the next session's line.
                return Ok(used == data.len());
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return Ok(false),
            Err(bad) => {
                eprintln!("a published port's connection: {bad}");
                return Ok(false);
            }
        }
    }
}

/// The agent's `err` line, of which `begun` is the start.
fn refusal(mut from: &UnixStream, begun: &[u8]) -> Fault {
    let mut line = begun.to_vec();
    let mut byte = [0u8; 1];
    while !line.contains(&b'\n') && line.len() < 4096 && from.read(&mut byte).is_ok_and(|n| n == 1)
    {
        line.push(byte[0]);
    }
    let end = line.iter().position(|b| *b == b'\n').unwrap_or(line.len());
    match doze_containers_proto::wire::decode::<Frame>(line.get(..end).unwrap_or_default()) {
        Ok(Frame::Err { fault, .. }) => fault,
        _ => fault(
            ErrorCode::Host,
            "the agent's answer on the dial port was not one",
        ),
    }
}

#[cfg(test)]
mod tests;
