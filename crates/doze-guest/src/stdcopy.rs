//! A process's standard output and standard error on one connection: Docker's own framing.
//!
//! A process with a terminal has one stream of bytes each way, and its connection carries them raw. A process
//! without one has two outputs to tell apart. There were two ways: a second ticket and a second connection for
//! standard error, or a framing on the one connection. The agent uses Docker's "stdcopy" framing, the one the
//! Docker Engine API itself puts on a hijacked `attach`, `logs` or `exec` connection when there is no terminal:
//!
//! ```text
//! byte 0     the stream: 1 standard output, 2 standard error
//! bytes 1-3  zero
//! bytes 4-7  the payload's length, big-endian
//! then       that many bytes
//! ```
//!
//! Why this one: the future Docker shim hands a client's hijacked connection straight to the agent's stream
//! connection and copies bytes both ways without looking at them. A docker client already expects exactly these
//! frames in one direction and sends raw standard input in the other, so nothing has to be re-framed, and one
//! connection per process keeps "attached" and "half-closed" meaning what they mean to that client. Two
//! connections would have had to be merged into this framing by the shim, with the ordering between them lost.
//!
//! The other direction (standard input) is always raw; closing the writing half is its end of file.

/// Which of a process's outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channel {
    /// Standard output: stream 1.
    Stdout,
    /// Standard error: stream 2.
    Stderr,
}

/// The length of a frame's header.
pub const HEADER: usize = 8;

/// The most payload [`frame`] puts in one frame. A frame is written whole, under a lock, so this bounds how long
/// one output holds the connection from the other.
pub const CHUNK: usize = 32 * 1024;

/// `bytes` as one frame: the header, then the bytes. `bytes` should be no longer than [`CHUNK`].
#[must_use]
pub fn frame(channel: Channel, bytes: &[u8]) -> Vec<u8> {
    let stream = match channel {
        Channel::Stdout => 1,
        Channel::Stderr => 2,
    };
    let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_be_bytes();
    let mut out = Vec::with_capacity(HEADER + bytes.len());
    out.extend_from_slice(&[stream, 0, 0, 0]);
    out.extend_from_slice(&length);
    out.extend_from_slice(bytes);
    out
}

/// Reads frames from bytes however they arrive, handing on payload as it comes (it does not wait for a frame
/// to be whole).
#[derive(Debug, Default)]
pub struct Decoder {
    header: Vec<u8>,
    channel: Option<Channel>,
    left: usize,
    /// Set when a header named a stream that is neither 1 nor 2: what follows cannot be trusted.
    broken: bool,
}

impl Decoder {
    /// A decoder at the start of a stream.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a header was not one. Nothing is handed on after that.
    #[must_use]
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Whether the bytes so far end exactly at the end of a frame.
    #[must_use]
    pub fn at_boundary(&self) -> bool {
        self.left == 0 && self.header.is_empty()
    }

    /// Takes more bytes and calls `each` with every piece of payload in them.
    pub fn push(&mut self, mut bytes: &[u8], mut each: impl FnMut(Channel, &[u8])) {
        while !bytes.is_empty() && !self.broken {
            if self.left == 0 {
                let want = HEADER - self.header.len();
                let (head, rest) = bytes.split_at(want.min(bytes.len()));
                self.header.extend_from_slice(head);
                bytes = rest;
                if let [stream, _, _, _, a, b, c, d] = self.header.as_slice() {
                    self.channel = match stream {
                        1 => Some(Channel::Stdout),
                        2 => Some(Channel::Stderr),
                        _ => None,
                    };
                    self.broken = self.channel.is_none();
                    self.left = usize::try_from(u32::from_be_bytes([*a, *b, *c, *d])).unwrap_or(0);
                    self.header.clear();
                }
                continue;
            }
            let (payload, rest) = bytes.split_at(self.left.min(bytes.len()));
            self.left -= payload.len();
            bytes = rest;
            if let Some(channel) = self.channel {
                each(channel, payload);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn decode(wire: &[u8], cuts: &[usize]) -> (Vec<u8>, Vec<u8>, bool) {
        let mut decoder = Decoder::new();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut ends: Vec<usize> = cuts.iter().map(|c| c % (wire.len() + 1)).collect();
        ends.sort_unstable();
        ends.push(wire.len());
        let mut at = 0;
        for end in ends {
            decoder.push(&wire[at.min(end)..end], |channel, bytes| match channel {
                Channel::Stdout => out.extend_from_slice(bytes),
                Channel::Stderr => err.extend_from_slice(bytes),
            });
            at = end.max(at);
        }
        (out, err, decoder.at_boundary() && !decoder.is_broken())
    }

    #[test]
    fn a_frame_is_dockers() {
        // What `docker logs` of `echo hi` puts on the wire.
        assert_eq!(
            frame(Channel::Stdout, b"hi\n"),
            [1, 0, 0, 0, 0, 0, 0, 3, b'h', b'i', b'\n']
        );
        assert_eq!(frame(Channel::Stderr, b""), [2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            &frame(Channel::Stderr, &[7; 300])[..8],
            &[2, 0, 0, 0, 0, 0, 1, 44]
        );
    }

    #[test]
    fn every_split_point_gives_the_same_bytes() {
        let mut wire = frame(Channel::Stdout, b"hello ");
        wire.extend(frame(Channel::Stderr, b"oops"));
        wire.extend(frame(Channel::Stdout, b""));
        wire.extend(frame(Channel::Stdout, b"world\0\xff"));
        for cut in 0..=wire.len() {
            for second in [cut, cut + 1, cut + 9] {
                let (out, err, whole) = decode(&wire, &[cut, second]);
                assert_eq!(
                    (out.as_slice(), err.as_slice(), whole),
                    (&b"hello world\0\xff"[..], &b"oops"[..], true),
                    "cut {cut} {second}"
                );
            }
        }
        // Cut short, the decoder knows it is inside a frame.
        assert!(!decode(&wire[..wire.len() - 1], &[]).2);
        assert!(!decode(&wire[..3], &[]).2);
    }

    #[test]
    fn a_header_that_is_not_one_stops_the_decoding() {
        let mut wire = frame(Channel::Stdout, b"good");
        wire.extend([3, 0, 0, 0, 0, 0, 0, 2, b'n', b'o']);
        wire.extend(frame(Channel::Stdout, b"after"));
        let (out, err, whole) = decode(&wire, &[]);
        assert_eq!(
            (out.as_slice(), err.is_empty(), whole),
            (&b"good"[..], true, false)
        );
    }

    proptest! {
        #[test]
        fn frames_survive_any_cutting(
            pieces in proptest::collection::vec((any::<bool>(), proptest::collection::vec(any::<u8>(), 0..5000)), 0..12),
            cuts in proptest::collection::vec(any::<usize>(), 0..10),
        ) {
            let (mut wire, mut want_out, mut want_err) = (Vec::new(), Vec::<u8>::new(), Vec::<u8>::new());
            for (is_err, bytes) in &pieces {
                let channel = if *is_err { Channel::Stderr } else { Channel::Stdout };
                wire.extend(frame(channel, bytes));
                if *is_err { want_err.extend(bytes) } else { want_out.extend(bytes) }
            }
            let (out, err, whole) = decode(&wire, &cuts);
            prop_assert_eq!(out, want_out);
            prop_assert_eq!(err, want_err);
            prop_assert!(whole);
        }

        #[test]
        fn no_bytes_panic_the_decoder(wire in proptest::collection::vec(any::<u8>(), 0..400), cuts in proptest::collection::vec(any::<usize>(), 0..6)) {
            let _ = decode(&wire, &cuts);
        }
    }
}
