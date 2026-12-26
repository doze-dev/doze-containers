//! The connection a session is carried on.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

/// A connection, shared by the threads that read and write it.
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
    /// Writes all of `head` then all of `payload`, in one call where it can (no copy of the payload).
    ///
    /// # Errors
    /// The connection failed.
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        let mut both = Vec::with_capacity(head.len() + payload.len());
        both.extend_from_slice(head);
        both.extend_from_slice(payload);
        self.write_all(&both)
    }
    /// Ends both directions, which wakes a thread blocked reading it.
    fn close(&self);
}

impl<W: Wire> Wire for &W {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        W::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        W::write_all(self, bytes)
    }
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        W::write_two(self, head, payload)
    }
    fn close(&self) {
        W::close(self);
    }
}

impl<W: Wire + Send> Wire for Arc<W> {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        W::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        W::write_all(self, bytes)
    }
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        W::write_two(self, head, payload)
    }
    fn close(&self) {
        W::close(self);
    }
}

/// Writes `head` and `payload` with vectored writes until both are out.
///
/// # Errors
/// `write`'s error; a write of nothing is `WriteZero`.
pub fn write_two_with(
    head: &[u8],
    payload: &[u8],
    mut write: impl FnMut(&[io::IoSlice<'_>]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut parts = [io::IoSlice::new(head), io::IoSlice::new(payload)];
    let mut left = &mut parts[..];
    while !left.is_empty() {
        match write(left) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => io::IoSlice::advance_slices(&mut left, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// `read` until a signal does not interrupt it: an interrupted read has read nothing and is no failure.
fn uninterrupted(mut read: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
    loop {
        match read() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            done => return done,
        }
    }
}

impl Wire for UnixStream {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        uninterrupted(|| Read::read(&mut &*self, buffer))
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        Write::write_all(&mut &*self, bytes)
    }
    fn write_two(&self, head: &[u8], payload: &[u8]) -> io::Result<()> {
        write_two_with(head, payload, |parts| {
            Write::write_vectored(&mut &*self, parts)
        })
    }
    fn close(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};

    use super::uninterrupted;

    #[test]
    fn an_interrupted_read_is_read_again_and_any_other_outcome_is_given() {
        let mut outcomes = vec![
            Ok(7),
            Err(Error::from(ErrorKind::Interrupted)),
            Err(Error::from(ErrorKind::Interrupted)),
        ];
        let read = uninterrupted(|| outcomes.pop().unwrap_or(Ok(0)));
        assert_eq!(read.ok(), Some(7));
        for kind in [ErrorKind::WouldBlock, ErrorKind::ConnectionReset] {
            let failed = uninterrupted(|| Err(kind.into()));
            assert_eq!(failed.map_err(|e| e.kind()), Err(kind));
        }
    }
}
