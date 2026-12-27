//! A published port's session on the dial port (see `guest::PortDial`), once the agent has connected to the container:
//! the engine's frames to the container's port, and the container's bytes back as frames after the answer byte.
//!
//! Pure over [`Wire`] and a TCP connection, so that it is tested on any Unix, and so that the engine's tests can use it.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};

use doze_containers_proto::guest::DIAL_CONNECTED;
use doze_session::{Framed, Windows, Wire};

/// The most read at once each way.
const CHUNK: usize = 256 * 1024;

/// One session's bytes both ways; `first` is what was read past its line and `windows` what the line asked for. Gives
/// what was read past the session's end if both ways ended whole (the connection carries the next session); `None` if not:
/// the connection is then of no more use.
pub fn carry<W: Wire>(
    wire: &W,
    container: &TcpStream,
    first: &[u8],
    windows: Option<Windows>,
) -> Option<Vec<u8>> {
    let frames = Framed::new(wire, first, windows.map(Windows::at_the_agent));
    frames.before_next(&[DIAL_CONNECTED]);
    let whole = std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let whole = upward(&frames, container);
                if !whole {
                    // The engine or the container is gone: the container's side ends, which ends the other direction.
                    let _ = container.shutdown(Shutdown::Both);
                }
                whole
            });
        let Ok(up) = up else {
            return false;
        };
        let whole = downward(&frames, container);
        if !whole {
            // The engine's side cannot be written: it ends, which ends the other direction.
            frames.cut();
        }
        up.join().unwrap_or(false) && whole
    });
    let _ = container.shutdown(Shutdown::Both);
    if whole { frames.finish() } else { None }
}

/// Feeds the engine's frames to the container, and at their end passes the half-close on. Whether they ended whole.
fn upward<W: Wire>(frames: &Framed<&W>, container: &TcpStream) -> bool {
    let mut to_container = container;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        match frames.read(&mut buffer) {
            Ok(0) => {
                let _ = container.shutdown(Shutdown::Write);
                return true;
            }
            Ok(n) => {
                let bytes = buffer.get(..n).unwrap_or_default();
                if to_container.write_all(bytes).is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

/// The container's bytes back as frames, and their end as the empty frame. What is ready at once after a read goes in the
/// same write (most replies are a frame and the end in one). Whether the end frame was written.
fn downward<W: Wire>(frames: &Framed<&W>, container: &TcpStream) -> bool {
    let mut chunk = vec![0u8; CHUNK];
    let mut from_container = container;
    loop {
        // A failed read ends the bytes as their end does.
        let mut read = from_container.read(&mut chunk).unwrap_or(0);
        let mut ended = read == 0;
        let space = chunk.get_mut(read..).unwrap_or_default();
        if !ended && !space.is_empty() {
            match rustix::net::recv(container, space, rustix::net::RecvFlags::DONTWAIT) {
                Ok((0, _)) => ended = true,
                Ok((more, _)) => read += more,
                Err(_) => {}
            }
        }
        let bytes = chunk.get(..read).unwrap_or_default();
        if ended {
            return frames.write_last(bytes).is_ok() && !frames.broken();
        }
        if frames.write_all(bytes).is_err() {
            return false;
        }
    }
}

#[cfg(test)]
#[path = "portsession_tests.rs"]
mod tests;
