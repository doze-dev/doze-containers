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
/// same machine, and a copy through user space halved its throughput). Elsewhere, or if
/// the kernel will not splice these, by `read` and `write`. `still` is asked each time a write has waited for `to`'s
/// write timeout: `false` gives the rest up, and is then the answer.
pub(super) fn carry_one_way(from: &TcpStream, to: &TcpStream, still: &dyn Fn() -> bool) -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(whole) = splice_one_way(from, to, still) {
        return whole;
    }
    copy(from, to, still)
}

/// The bytes of `from` into `to` through a pipe of up to 1 MiB, with `splice(2)`, until `from` ends. `Err` before
/// a byte moved means "not here" (the caller copies instead); after, the connection is broken either way.
#[cfg(target_os = "linux")]
fn splice_one_way(
    from: &TcpStream,
    to: &TcpStream,
    still: &dyn Fn() -> bool,
) -> std::io::Result<bool> {
    use rustix::io::Errno;
    use rustix::pipe::{PipeFlags, SpliceFlags, fcntl_setpipe_size, pipe_with, splice};
    let (out, into) = pipe_with(PipeFlags::CLOEXEC)?;
    // A larger pipe moves bulk in fewer calls; a host that caps pipes lower keeps the default (64 KiB).
    let _ = fcntl_setpipe_size(&into, COPY_MOST.min(1 << 20));
    let mut moved = false;
    loop {
        let read = match splice(from, None, &into, None, COPY_MOST, SpliceFlags::MOVE) {
            Ok(0) => return Ok(true),
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            // Not a kernel or a socket that splices: copied the old way, if nothing has moved yet.
            Err(e) if !moved => return Err(e.into()),
            Err(_) => return Ok(true),
        };
        moved = true;
        let mut left = read;
        while left > 0 {
            match splice(&out, None, to, None, left, SpliceFlags::MOVE) {
                Ok(0) => return Ok(true),
                Ok(n) => left -= n,
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) if still() => {}
                Err(Errno::AGAIN) => return Ok(false),
                // The other side went away: what is in the pipe is lost with it, as with a write.
                Err(_) => return Ok(true),
            }
        }
    }
}

/// Copies one direction until it ends (the caller passes the end on). `still` and the answer as [`carry_one_way`]'s.
pub(super) fn copy(mut from: impl Read, mut to: impl Write, still: &dyn Fn() -> bool) -> bool {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match read_again(&mut from, &mut chunk) {
            Ok(0) | Err(_) => return true,
            Ok(n) => {
                match write_while(&mut to, chunk.get(..n).unwrap_or_default(), still) {
                    Ok(true) => {}
                    Ok(false) => return false,
                    Err(_) => return true,
                }
                if n == chunk.len() && chunk.len() < COPY_MOST {
                    chunk.resize(chunk.len() * 2, 0);
                }
            }
        }
    }
}

/// All of `bytes`, however long `to` takes, while `still` says so each time a write timed out.
fn write_while(
    to: &mut impl Write,
    mut bytes: &[u8],
    still: &dyn Fn() -> bool,
) -> std::io::Result<bool> {
    use std::io::ErrorKind;
    while !bytes.is_empty() {
        match to.write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => bytes = bytes.get(n..).unwrap_or_default(),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if !still() {
                    return Ok(false);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::net::TcpListener;
    use std::time::Duration;

    /// The same upload on the road by the VM's address: given up once the client is gone, and not while it is there.
    #[test]
    fn a_stuck_upload_is_given_up_when_its_client_is_gone() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = || {
            let theirs = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            (theirs, listener.accept().unwrap().0)
        };
        let ((user, from), (to, _unread)) = (pair(), pair());
        to.set_write_timeout(Some(super::super::gone::LOOK))
            .unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let still = || !super::super::gone::gone(&from);
            let _ = tell.send(carry_one_way(&from, &to, &still));
        });
        user.set_write_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        while (&user).write(&[7; 65_536]).is_ok() {}
        assert!(told.recv_timeout(Duration::from_millis(500)).is_err());
        socket2::SockRef::from(&user)
            .set_linger(Some(Duration::ZERO))
            .unwrap();
        drop(user);
        assert!(!told.recv_timeout(Duration::from_secs(5)).unwrap());
    }
}
