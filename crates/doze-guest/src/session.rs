//! A stream session on the dial port (`guest::STREAM_SESSIONS`), as the agent carries it: the dial-port
//! connection on one side, in frames, and on the other a socket pair whose far end is handed to the stream's
//! usual handler (a process's stream, an archive, a dialled connection, a connection to the engine's socket) as if
//! it were a stream connection of the stream port. The handler's half-close becomes the agent's end frame and the
//! engine's end frame becomes the handler's half-close, so neither end depends on Virtualization.framework
//! passing a half-close on (it now and then does not, either way).
//!
//! Pure over [`Wire`] and a Unix socket pair, so that it is tested on any Unix.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use doze_containers_proto::frames::{Deframer, header};

/// The dial-port connection, as the relay uses it.
pub trait Wire: Sync {
    /// Reads what has arrived; 0 at the connection's end.
    ///
    /// # Errors
    /// The connection failed.
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;
    /// Writes all of `bytes`.
    ///
    /// # Errors
    /// The connection failed.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// Ends both directions, which wakes a thread blocked reading it.
    fn close(&self);
}

impl Wire for UnixStream {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        Read::read(&mut &*self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        Write::write_all(&mut &*self, bytes)
    }
    fn close(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

/// The most read at once each way, and so the longest frame sent (under `frames::MAX_FRAME`).
const CHUNK: usize = 256 * 1024;

/// Carries one stream session between `wire`, after the session's line (`first` is what was read past it), and
/// `local`, the relay's end of the pair, until both ways have ended. Gives what was read past the engine's end
/// frame if both ways ended whole (the connection then carries the next session's line); `None` if the engine's
/// side ended or failed first, in which case `wire` may be closed and `local` is shut both ways (the handler
/// reads its end and sees the other side gone, as with a stream connection that dropped).
pub fn relay<W: Wire>(wire: &W, first: &[u8], local: &UnixStream) -> Option<Vec<u8>> {
    std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .name("session-up".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                let after = upward(wire, first, local);
                if after.is_none() {
                    // The engine is gone: the handler's side ends too, which ends the other direction.
                    let _ = local.shutdown(Shutdown::Both);
                }
                after
            });
        let Ok(up) = up else {
            wire.close();
            let _ = local.shutdown(Shutdown::Both);
            return None;
        };
        let whole = downward(wire, local);
        if !whole {
            // The engine's side cannot be written: it ends, which ends the other direction.
            wire.close();
            let _ = local.shutdown(Shutdown::Both);
        }
        up.join().ok().flatten().filter(|_| whole)
    })
}

/// The engine's frames to the handler, and at their end frame the handler's half-close; what came after the end
/// frame is given back. Once the handler takes no more (it closed its side), the rest of the frames are read
/// and dropped, so that the session can still end whole. `None` if the connection ended or failed first.
fn upward<W: Wire>(wire: &W, first: &[u8], local: &UnixStream) -> Option<Vec<u8>> {
    let mut frames = Deframer::new();
    let mut taking = true;
    let mut buffer = vec![0u8; CHUNK];
    // The payloads of what one read brought, written to the handler at once (a client's writes come in many
    // small frames).
    let mut payloads = Vec::with_capacity(CHUNK);
    let mut data: &[u8] = first;
    loop {
        payloads.clear();
        let used = frames
            .feed(data, |payload| {
                payloads.extend_from_slice(payload);
                Ok::<(), ()>(())
            })
            .ok()?
            .ok()?;
        if taking && !payloads.is_empty() && Write::write_all(&mut { local }, &payloads).is_err() {
            taking = false;
        }
        if frames.ended() {
            let _ = local.shutdown(Shutdown::Write);
            return Some(data.get(used..).unwrap_or_default().to_vec());
        }
        let read = wire.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        data = buffer.get(..read).unwrap_or_default();
    }
}

/// The handler's bytes to the engine as frames, and its end (or a failed read) as the end frame. Whether the end
/// frame was written.
fn downward<W: Wire>(wire: &W, local: &UnixStream) -> bool {
    // Read straight in after the frame's header, which is filled in once the length is known.
    let mut out = vec![0u8; CHUNK + 4];
    let mut reading = local;
    loop {
        let read = out
            .get_mut(4..)
            .map_or(0, |space| Read::read(&mut reading, space).unwrap_or(0));
        if let Some(head) = out.get_mut(..4) {
            head.copy_from_slice(&header(u32::try_from(read).unwrap_or(0)));
        }
        if wire
            .write_all(out.get(..4 + read).unwrap_or_default())
            .is_err()
        {
            return false;
        }
        if read == 0 {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)] // WHY: tests

    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use doze_containers_proto::frames::{Deframer, push_frame};

    use super::relay;

    /// Reads frames from `engine` until the end frame: the payload.
    fn frames_from(engine: &mut UnixStream) -> Vec<u8> {
        let mut deframer = Deframer::new();
        let mut got = Vec::new();
        let mut chunk = [0u8; 4096];
        while !deframer.ended() {
            let n = engine.read(&mut chunk).unwrap();
            assert!(n > 0, "the connection ended before the end frame");
            deframer
                .feed(&chunk[..n], |p| {
                    got.extend_from_slice(p);
                    Ok::<(), ()>(())
                })
                .unwrap()
                .unwrap();
        }
        got
    }

    #[test]
    fn a_session_carries_both_ways_ends_by_frames_and_leaves_the_next_line() {
        let (wire, mut engine) = UnixStream::pair().unwrap();
        let (local, handler) = UnixStream::pair().unwrap();
        // The handler: a greeting, then what it reads back with "echo:" before it, and its half-close at the
        // end of its input (as `cat` would end).
        let echo = std::thread::spawn(move || {
            let mut handler = handler;
            handler.write_all(b"hello\n").unwrap();
            let mut input = Vec::new();
            handler.read_to_end(&mut input).unwrap();
            handler.write_all(b"echo:").unwrap();
            handler.write_all(&input).unwrap();
            handler.shutdown(Shutdown::Write).unwrap();
        });
        let mut up = Vec::new();
        push_frame(&mut up, b"in");
        let first = up.clone();
        let mut rest = Vec::new();
        push_frame(&mut rest, b"put\n");
        push_frame(&mut rest, b"");
        rest.extend_from_slice(b"{\"next\":1}\n");
        engine.write_all(&rest).unwrap();
        let after = relay(&wire, &first, &local).unwrap();
        echo.join().unwrap();
        // The next session's line, or the part of it read past the end frame.
        assert!(b"{\"next\":1}\n".starts_with(&after), "{after:?}");
        assert_eq!(frames_from(&mut engine), b"hello\necho:input\n");
        // The connection was not closed: it carries the next session.
        engine
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        assert!(
            engine.read(&mut [0u8; 1]).is_err(),
            "nothing more, and no end"
        );
    }

    #[test]
    fn the_engine_gone_without_its_end_frame_cuts_the_session_and_the_handler_sees_it() {
        let (wire, mut engine) = UnixStream::pair().unwrap();
        let (local, mut handler) = UnixStream::pair().unwrap();
        let mut some = Vec::new();
        push_frame(&mut some, b"partial");
        engine.write_all(&some).unwrap();
        drop(engine);
        let watcher = std::thread::spawn(move || {
            let mut got = Vec::new();
            let _ = handler.read_to_end(&mut got);
            // Its writes fail once the relay has shut its side both ways.
            let gone = (0..200).any(|_| {
                std::thread::sleep(Duration::from_millis(5));
                handler.write_all(b"x").is_err()
            });
            (got, gone)
        });
        assert_eq!(relay(&wire, &[], &local), None);
        drop(local);
        let (got, gone) = watcher.join().unwrap();
        assert_eq!(got, b"partial");
        assert!(gone);
    }

    #[test]
    fn input_the_handler_no_longer_takes_is_dropped_and_the_session_still_ends_whole() {
        let (wire, mut engine) = UnixStream::pair().unwrap();
        let (local, handler) = UnixStream::pair().unwrap();
        // The handler writes its output and closes at once, both ways, reading nothing (a process without input).
        handler.shutdown(Shutdown::Both).unwrap();
        drop(handler);
        let mut up = Vec::new();
        for _ in 0..64 {
            push_frame(&mut up, &[7u8; 16 * 1024]);
        }
        push_frame(&mut up, b"");
        let sender = std::thread::spawn(move || {
            engine.write_all(&up).unwrap();
            frames_from(&mut engine)
        });
        assert_eq!(relay(&wire, &[], &local), Some(Vec::new()));
        assert_eq!(sender.join().unwrap(), b"");
    }
}
