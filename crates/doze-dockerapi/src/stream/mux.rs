//! Docker's multiplexed stream: `[kind, 0, 0, 0, len as u32 big-endian]` then `len` bytes, repeated.
//!
//! Attach, exec and logs use it when the container has no TTY (`application/vnd.docker.multiplexed-stream`).
//! With a TTY the stream is raw and this module is not involved.

/// The length of a frame header.
pub const HEADER_LEN: usize = 8;

/// The largest payload [`FrameDecoder::new`] accepts: 16 MiB. Docker writes frames of at most 32 KiB.
pub const DEFAULT_MAX_FRAME: usize = 16 * 1024 * 1024;

/// Which stream a frame belongs to: the first byte of its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamKind {
    /// 0: stdin. Docker never sends it; it exists in the format.
    Stdin,
    /// 1: stdout.
    Stdout,
    /// 2: stderr.
    Stderr,
    /// 3: an error from the engine itself, which ends the stream.
    SystemErr,
}

impl StreamKind {
    /// The byte on the wire.
    #[must_use]
    pub fn byte(self) -> u8 {
        match self {
            Self::Stdin => 0,
            Self::Stdout => 1,
            Self::Stderr => 2,
            Self::SystemErr => 3,
        }
    }

    /// The kind a byte stands for.
    #[must_use]
    pub fn from_byte(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Stdin),
            1 => Some(Self::Stdout),
            2 => Some(Self::Stderr),
            3 => Some(Self::SystemErr),
            _ => None,
        }
    }
}

/// What can be wrong with a multiplexed stream.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MuxError {
    /// The first byte of a header is not 0, 1, 2 or 3. The stream is probably raw (a TTY), not multiplexed.
    #[error("unknown stream type {0} in a multiplexed frame")]
    UnknownStream(u8),
    /// A frame is longer than the decoder's bound, or than the format can say.
    #[error("frame of {len} bytes is over the limit of {max}")]
    TooLarge {
        /// The length the header claims, or the payload offered to the encoder.
        len: u64,
        /// The bound.
        max: u64,
    },
    /// The stream ended inside a header or a payload.
    #[error("stream ended in the middle of a frame")]
    Truncated,
}

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Which stream.
    pub kind: StreamKind,
    /// The bytes. Can be empty.
    pub payload: Vec<u8>,
}

/// Appends one frame to `out`.
///
/// # Errors
/// [`MuxError::TooLarge`] when the payload does not fit a `u32` length; split it first.
pub fn encode_frame(kind: StreamKind, payload: &[u8], out: &mut Vec<u8>) -> Result<(), MuxError> {
    let len = u32::try_from(payload.len()).map_err(|_| MuxError::TooLarge {
        len: payload.len() as u64,
        max: u64::from(u32::MAX),
    })?;
    out.reserve(HEADER_LEN + payload.len());
    out.extend_from_slice(&[kind.byte(), 0, 0, 0]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

#[derive(Debug)]
struct Pending {
    kind: StreamKind,
    remaining: usize,
    payload: Vec<u8>,
}

/// Decodes frames from input cut at any byte.
#[derive(Debug)]
pub struct FrameDecoder {
    max: usize,
    header: Vec<u8>,
    pending: Option<Pending>,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameDecoder {
    /// A decoder that refuses frames over [`DEFAULT_MAX_FRAME`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_frame(DEFAULT_MAX_FRAME)
    }

    /// A decoder that refuses frames over `max` bytes, which is also the most it ever buffers.
    #[must_use]
    pub fn with_max_frame(max: usize) -> Self {
        Self {
            max,
            header: Vec::with_capacity(HEADER_LEN),
            pending: None,
        }
    }

    /// Takes the next piece of input and appends every frame it completes to `out`.
    ///
    /// # Errors
    /// [`MuxError::UnknownStream`] or [`MuxError::TooLarge`]; after an error the decoder must not be used again.
    pub fn push(&mut self, mut input: &[u8], out: &mut Vec<Frame>) -> Result<(), MuxError> {
        while !input.is_empty() {
            input = match self.pending.take() {
                Some(pending) => self.take_payload(pending, input, out),
                None => self.take_header(input, out)?,
            };
        }
        Ok(())
    }

    fn take_payload<'i>(
        &mut self,
        mut pending: Pending,
        input: &'i [u8],
        out: &mut Vec<Frame>,
    ) -> &'i [u8] {
        let (now, rest) = input.split_at(pending.remaining.min(input.len()));
        pending.payload.extend_from_slice(now);
        pending.remaining -= now.len();
        if pending.remaining == 0 {
            out.push(Frame {
                kind: pending.kind,
                payload: pending.payload,
            });
        } else {
            self.pending = Some(pending);
        }
        rest
    }

    fn take_header<'i>(
        &mut self,
        input: &'i [u8],
        out: &mut Vec<Frame>,
    ) -> Result<&'i [u8], MuxError> {
        let need = HEADER_LEN.saturating_sub(self.header.len());
        let (now, rest) = input.split_at(need.min(input.len()));
        self.header.extend_from_slice(now);
        if self.header.len() < HEADER_LEN {
            return Ok(rest);
        }
        let kind_byte = self.header.first().copied().unwrap_or_default();
        let len = self
            .header
            .last_chunk::<4>()
            .map_or(0, |b| u32::from_be_bytes(*b));
        let kind = StreamKind::from_byte(kind_byte).ok_or(MuxError::UnknownStream(kind_byte))?;
        self.header.clear();
        let remaining =
            usize::try_from(len)
                .ok()
                .filter(|n| *n <= self.max)
                .ok_or(MuxError::TooLarge {
                    len: u64::from(len),
                    max: self.max as u64,
                })?;
        if remaining == 0 {
            out.push(Frame {
                kind,
                payload: Vec::new(),
            });
        } else {
            // A header may lie about what follows; grow with the bytes that arrive, not with the claim.
            let payload = Vec::with_capacity(remaining.min(64 * 1024));
            self.pending = Some(Pending {
                kind,
                remaining,
                payload,
            });
        }
        Ok(rest)
    }

    /// Whether the decoder is between frames, so the stream may end here.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.header.is_empty() && self.pending.is_none()
    }

    /// Call when the stream ends.
    ///
    /// # Errors
    /// [`MuxError::Truncated`] when it ended inside a frame.
    pub fn finish(&self) -> Result<(), MuxError> {
        if self.is_idle() {
            Ok(())
        } else {
            Err(MuxError::Truncated)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout() {
        let mut out = Vec::new();
        encode_frame(StreamKind::Stderr, b"hello", &mut out).unwrap();
        assert_eq!(out, [2, 0, 0, 0, 0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o']);
        out.clear();
        encode_frame(StreamKind::Stdout, &[7; 300], &mut out).unwrap();
        assert_eq!(&out[..8], [1, 0, 0, 0, 0, 0, 1, 44]);
        assert_eq!(out.len(), 308);
    }

    #[test]
    fn decodes_several_frames_and_empty_ones() {
        let mut wire = Vec::new();
        encode_frame(StreamKind::Stdout, b"out", &mut wire).unwrap();
        encode_frame(StreamKind::Stdin, b"", &mut wire).unwrap();
        encode_frame(StreamKind::SystemErr, b"boom", &mut wire).unwrap();
        let mut d = FrameDecoder::new();
        let mut frames = Vec::new();
        d.push(&wire, &mut frames).unwrap();
        d.finish().unwrap();
        let got: Vec<(StreamKind, &[u8])> = frames
            .iter()
            .map(|f| (f.kind, f.payload.as_slice()))
            .collect();
        assert_eq!(
            got,
            [
                (StreamKind::Stdout, &b"out"[..]),
                (StreamKind::Stdin, &b""[..]),
                (StreamKind::SystemErr, &b"boom"[..])
            ]
        );
    }

    #[test]
    fn refuses_bad_input() {
        let mut frames = Vec::new();
        let mut d = FrameDecoder::new();
        assert_eq!(
            d.push(&[4, 0, 0, 0, 0, 0, 0, 1], &mut frames),
            Err(MuxError::UnknownStream(4))
        );
        // What a raw TTY stream looks like to this decoder.
        let mut d = FrameDecoder::new();
        assert_eq!(
            d.push(b"hello world", &mut frames),
            Err(MuxError::UnknownStream(b'h'))
        );
        let mut d = FrameDecoder::with_max_frame(10);
        assert_eq!(
            d.push(&[1, 0, 0, 0, 0, 0, 0, 11], &mut frames),
            Err(MuxError::TooLarge { len: 11, max: 10 })
        );
        let mut d = FrameDecoder::with_max_frame(10);
        d.push(&[1, 0, 0, 0, 0, 0, 0, 10, 1, 2], &mut frames)
            .unwrap();
        assert!(!d.is_idle());
        assert_eq!(d.finish(), Err(MuxError::Truncated));
        let mut d = FrameDecoder::new();
        d.push(&[1, 0, 0], &mut frames).unwrap();
        assert_eq!(d.finish(), Err(MuxError::Truncated));
        assert!(frames.is_empty());
    }

    #[test]
    fn a_huge_claim_does_not_allocate() {
        let mut d = FrameDecoder::with_max_frame(usize::MAX);
        let mut frames = Vec::new();
        d.push(&[1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1], &mut frames)
            .unwrap();
        assert!(frames.is_empty());
        assert!(d.pending.as_ref().unwrap().payload.capacity() <= 64 * 1024);
    }

    #[test]
    fn ignores_the_padding_bytes() {
        let mut d = FrameDecoder::new();
        let mut frames = Vec::new();
        d.push(&[1, 9, 9, 9, 0, 0, 0, 1, b'x'], &mut frames)
            .unwrap();
        assert_eq!(
            frames,
            [Frame {
                kind: StreamKind::Stdout,
                payload: b"x".to_vec()
            }]
        );
    }
}
