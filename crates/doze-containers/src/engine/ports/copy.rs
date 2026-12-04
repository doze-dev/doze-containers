//! One direction of a carried connection: `splice(2)` on Linux, `read` and `write` elsewhere.

use std::io::{Read, Write};
use std::net::TcpStream;

use super::COPY_MOST;

/// A read, tried again when a signal cut it short (that is not the connection's end).
pub(super) fn read_again(from: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match from.read(buffer) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// One direction of a TCP connection carried to another, until it ends (the caller passes the end on). On
/// Linux by `splice(2)` through a pipe: the bytes go from one socket's buffers to the other's inside the kernel,
/// never through this process (a published port on a Linux host is a relay between two TCP connections of the
/// same machine, and a copy through user space halved its throughput: h2h section 4, 1 Dec). Elsewhere, or if
/// the kernel will not splice these, by `read` and `write`.
pub(super) fn carry_one_way(from: &TcpStream, to: &TcpStream) {
    #[cfg(target_os = "linux")]
    if splice_one_way(from, to).is_ok() {
        return;
    }
    copy(from, to, || {});
}

/// The bytes of `from` into `to` through a pipe of up to 1 MiB, with `splice(2)`, until `from` ends. `Err` before
/// a byte moved means "not here" (the caller copies instead); after, the connection is broken either way.
#[cfg(target_os = "linux")]
fn splice_one_way(from: &TcpStream, to: &TcpStream) -> std::io::Result<()> {
    use rustix::io::Errno;
    use rustix::pipe::{PipeFlags, SpliceFlags, fcntl_setpipe_size, pipe_with, splice};
    let (out, into) = pipe_with(PipeFlags::CLOEXEC)?;
    // A larger pipe moves bulk in fewer calls; a host that caps pipes lower keeps the default (64 KiB).
    let _ = fcntl_setpipe_size(&into, COPY_MOST.min(1 << 20));
    let mut moved = false;
    loop {
        let read = match splice(from, None, &into, None, COPY_MOST, SpliceFlags::MOVE) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            // Not a kernel or a socket that splices: copied the old way, if nothing has moved yet.
            Err(e) if !moved => return Err(e.into()),
            Err(_) => return Ok(()),
        };
        moved = true;
        let mut left = read;
        while left > 0 {
            match splice(&out, None, to, None, left, SpliceFlags::MOVE) {
                Ok(0) => return Ok(()),
                Ok(n) => left -= n,
                Err(Errno::INTR) => {}
                // The other side went away: what is in the pipe is lost with it, as with a write.
                Err(_) => return Ok(()),
            }
        }
    }
}

/// Copies one direction until it ends, and passes the end on as a half-close.
pub(super) fn copy(mut from: impl Read, mut to: impl Write, done: impl FnOnce()) {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match read_again(&mut from, &mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(chunk.get(..n).unwrap_or_default()).is_err() {
                    break;
                }
                if n == chunk.len() && chunk.len() < COPY_MOST {
                    chunk.resize(chunk.len() * 2, 0);
                }
            }
        }
    }
    done();
}
