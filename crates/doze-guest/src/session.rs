//! A stream session on the dial port (see `guest::PortDial`), as the agent carries it: the dial-port
//! connection on one side, in frames, and on the other a socket pair whose far end is handed to the stream's
//! usual handler (a process's stream, an archive, a dialled connection, a connection to the engine's socket) as if
//! it were a stream connection of the stream port. The handler's half-close becomes the agent's end frame and the
//! engine's end frame becomes the handler's half-close, so neither end depends on Virtualization.framework
//! passing a half-close on (it now and then does not, either way).
//!
//! A handler that can take the frames itself (an archive: one thread, reads, writes and a half-close) is served
//! by [`Framed`] instead, straight on the connection: no socket pair, no relay thread, no extra copy (the pair
//! cost a 256 MiB `docker cp` 10-25 %).
//!
//! The frames, and the window that keeps one stream from stopping the VM's every connection, are `doze-session`'s.
//! Pure over [`Wire`] and a Unix socket pair, so that it is tested on any Unix.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use doze_session::Windows;
pub use doze_session::{Framed, Wire, write_two_with};

/// The most read at once each way.
const CHUNK: usize = 256 * 1024;

/// Carries one stream session between `wire`, after the session's line (`first` is what was read past it), and
/// `local`, the relay's end of the pair, until both ways have ended. `windows` is what the line asked for. Gives what
/// was read past the session if both ways ended whole (the connection then carries the next session's line); `None`
/// if the engine's side ended or failed first, in which case `wire` may be closed and `local` is shut both ways (the
/// handler reads its end and sees the other side gone, as with a stream connection that dropped).
pub fn relay<W: Wire>(
    wire: &W,
    first: &[u8],
    windows: Option<Windows>,
    local: &UnixStream,
) -> Option<Vec<u8>> {
    let frames = Framed::new(wire, first, windows.map(Windows::at_the_agent));
    let whole = std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .name("session-up".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let whole = upward(&frames, local);
                if !whole {
                    // The engine is gone: the handler's side ends too, which ends the other direction.
                    let _ = local.shutdown(Shutdown::Both);
                }
                whole
            });
        let Ok(up) = up else {
            frames.cut();
            let _ = local.shutdown(Shutdown::Both);
            return false;
        };
        let whole = downward(&frames, local);
        if !whole {
            // The engine's side cannot be written: it ends, which ends the other direction.
            frames.cut();
            let _ = local.shutdown(Shutdown::Both);
        }
        up.join().unwrap_or(false) && whole
    });
    if whole { frames.finish() } else { None }
}

/// The engine's bytes to the handler, and at their end the handler's half-close. Once the handler takes no more (it
/// closed its side), the rest is read and dropped, so that the session can still end whole. `false` if the connection
/// ended or failed first.
fn upward<W: Wire>(frames: &Framed<&W>, local: &UnixStream) -> bool {
    let mut taking = true;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        match frames.read(&mut buffer) {
            Ok(0) => {
                let _ = local.shutdown(Shutdown::Write);
                return true;
            }
            Ok(n) => {
                let bytes = buffer.get(..n).unwrap_or_default();
                taking = taking && Write::write_all(&mut { local }, bytes).is_ok();
            }
            Err(_) => return false,
        }
    }
}

/// The handler's bytes to the engine, and its end (or a failed read) as the end frame. Whether the end was written.
fn downward<W: Wire>(frames: &Framed<&W>, local: &UnixStream) -> bool {
    let mut buffer = vec![0u8; CHUNK];
    let mut reading = local;
    loop {
        let read = Read::read(&mut reading, &mut buffer).unwrap_or(0);
        if read == 0 {
            frames.close_write();
            return !frames.broken();
        }
        if frames
            .write_all(buffer.get(..read).unwrap_or_default())
            .is_err()
        {
            return false;
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
