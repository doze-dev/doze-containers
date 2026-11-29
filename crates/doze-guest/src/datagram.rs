//! Datagrams on a byte stream: how a UDP `dial` travels on its stream connection.
//!
//! A stream connection is bytes with no boundaries, and a datagram is nothing but its boundaries. So each
//! datagram goes with its length before it, the same both ways:
//!
//! ```text
//! bytes 0-1  the datagram's length, big-endian
//! then       that many bytes
//! ```
//!
//! A length of zero is an empty datagram, which UDP allows and which is passed on. The longest datagram is
//! [`MAX`], 65,507 bytes: the most UDP carries over IPv4 (65,535 less the IP and UDP headers), and the limit
//! used for IPv6 too. Sixteen bits can say more than that, so a length above [`MAX`] is malformed: nothing sane
//! sent it, what follows cannot be trusted to be a boundary, and the reader ends the stream ([`Decoder::push`]
//! says [`Malformed`] and from then on gives nothing). A sender is refused a longer datagram before a byte of
//! it is written ([`encode`] says [`TooLong`]), and the stream stays good. A stream that ends inside a frame
//! loses that frame: half a datagram is never delivered.

use std::io::{self, Read, Write};

/// The longest datagram that can be carried: what UDP itself carries over IPv4.
pub const MAX: usize = 65_507;

/// The length of the header before each datagram.
pub const HEADER: usize = 2;

/// A datagram longer than [`MAX`] was offered for sending. Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong(pub usize);

/// A header gave a length above [`MAX`]. The stream is of no further use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed(pub usize);

/// The header for a datagram of `length` bytes.
///
/// # Errors
/// [`TooLong`] above [`MAX`].
pub fn header(length: usize) -> Result<[u8; HEADER], TooLong> {
    match u16::try_from(length) {
        Ok(short) if length <= MAX => Ok(short.to_be_bytes()),
        _ => Err(TooLong(length)),
    }
}

/// Appends `datagram` to `out` as one frame.
///
/// # Errors
/// [`TooLong`] above [`MAX`]; `out` is left as it was.
pub fn encode(datagram: &[u8], out: &mut Vec<u8>) -> Result<(), TooLong> {
    out.extend_from_slice(&header(datagram.len())?);
    out.extend_from_slice(datagram);
    Ok(())
}

/// Turns the bytes of a stream, however they were cut up on the way, back into datagrams.
#[derive(Debug, Default)]
pub struct Decoder {
    held: Vec<u8>,
    broken: Option<Malformed>,
}

impl Decoder {
    /// A decoder at the start of a stream.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next bytes of the stream and gives `each` every datagram they complete, in order.
    ///
    /// # Errors
    /// [`Malformed`] at the first length above [`MAX`]. The datagrams before it were given; nothing is given
    /// after it, now or on any later call.
    pub fn push(&mut self, bytes: &[u8], mut each: impl FnMut(&[u8])) -> Result<(), Malformed> {
        if let Some(broken) = self.broken {
            return Err(broken);
        }
        self.held.extend_from_slice(bytes);
        let mut at = 0;
        let outcome = loop {
            let rest = self.held.get(at..).unwrap_or_default();
            let Some((&[high, low], after)) = rest.split_first_chunk::<HEADER>() else {
                break Ok(());
            };
            let length = usize::from(u16::from_be_bytes([high, low]));
            if length > MAX {
                self.broken = Some(Malformed(length));
                break Err(Malformed(length));
            }
            let Some(datagram) = after.get(..length) else {
                break Ok(());
            };
            each(datagram);
            at += HEADER + length;
        };
        self.held.drain(..at.min(self.held.len()));
        if outcome.is_err() {
            self.held.clear();
        }
        outcome
    }

    /// How many bytes of an unfinished frame are held. Not zero when the stream has ended means the last
    /// datagram was cut short, and is lost.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.held.len()
    }
}

/// A stream that carries datagrams: the engine's end of a UDP `dial`, over anything that reads and writes.
#[derive(Debug)]
pub struct Framed<S> {
    stream: S,
    decoder: Decoder,
    ready: std::collections::VecDeque<Vec<u8>>,
}

impl<S: Read + Write> Framed<S> {
    /// `stream` as a carrier of datagrams, from its next byte on.
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            decoder: Decoder::new(),
            ready: std::collections::VecDeque::new(),
        }
    }

    /// The stream underneath (to set a time limit on it, or to close it).
    pub fn stream(&self) -> &S {
        &self.stream
    }

    /// Sends one datagram: its header and its bytes in one write.
    ///
    /// # Errors
    /// `InvalidInput` for a datagram longer than [`MAX`] (nothing is written), or the stream's own error.
    pub fn send(&mut self, datagram: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(HEADER + datagram.len());
        encode(datagram, &mut frame).map_err(|TooLong(length)| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a datagram of {length} bytes is longer than {MAX}"),
            )
        })?;
        self.stream.write_all(&frame)
    }

    /// The next datagram, or `None` when the stream has ended.
    ///
    /// # Errors
    /// The stream's own error (a time limit among them), or `InvalidData` for a malformed length.
    pub fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            if let Some(datagram) = self.ready.pop_front() {
                return Ok(Some(datagram));
            }
            let read = self.stream.read(&mut buffer)?;
            if read == 0 {
                return Ok(None);
            }
            let ready = &mut self.ready;
            self.decoder
                .push(buffer.get(..read).unwrap_or_default(), |datagram| {
                    ready.push_back(datagram.to_vec());
                })
                .map_err(|Malformed(length)| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("a datagram's length says {length}, above {MAX}"),
                    )
                })?;
        }
    }
}

#[cfg(test)]
#[path = "datagram_tests.rs"]
mod tests;
