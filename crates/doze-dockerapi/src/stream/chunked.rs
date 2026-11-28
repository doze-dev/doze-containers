//! HTTP/1.1 chunked transfer encoding (RFC 9112, section 7.1).
//!
//! The Docker CLI uploads a build context (`POST /build`) and a saved image (`POST /images/load`) chunked, and a
//! server streams its own open-ended answers the same way.

/// The longest chunk-size line (size, extensions) the decoder reads.
const MAX_SIZE_LINE: usize = 256;
/// The most trailer bytes the decoder reads and throws away.
const MAX_TRAILER_BYTES: usize = 8 * 1024;

/// What can be wrong with a chunked body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChunkedError {
    /// A chunk-size line is not hex digits, or is absurdly long.
    #[error("bad chunk size line")]
    BadSize,
    /// A chunk's data is not followed by CR LF.
    #[error("chunk data is not followed by CRLF")]
    BadChunkEnd,
    /// The trailer section is longer than this decoder reads.
    #[error("trailers too long")]
    TrailersTooLong,
    /// The body ended before its last chunk.
    #[error("chunked body ended early")]
    Truncated,
}

/// Appends `data` as one chunk. Empty data appends nothing, because an empty chunk would end the body.
pub fn encode_chunk(data: &[u8], out: &mut Vec<u8>) {
    if data.is_empty() {
        return;
    }
    out.extend_from_slice(format!("{:x}\r\n", data.len()).as_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
}

/// Appends the last chunk, with no trailers: the end of the body.
pub fn encode_last_chunk(out: &mut Vec<u8>) {
    out.extend_from_slice(b"0\r\n\r\n");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Size,
    Data(u64),
    DataCr,
    DataLf,
    Trailer,
    Done,
}

/// Decodes a chunked body from input cut at any byte. It buffers one size line at most; data passes straight through.
#[derive(Debug)]
pub struct ChunkedDecoder {
    state: State,
    line: Vec<u8>,
    trailer_bytes: usize,
}

impl Default for ChunkedDecoder {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_size(line: &[u8]) -> Result<u64, ChunkedError> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let digits = line
        .split(|b| *b == b';')
        .next()
        .unwrap_or_default()
        .trim_ascii();
    if digits.is_empty() || digits.len() > 16 {
        return Err(ChunkedError::BadSize);
    }
    let text = std::str::from_utf8(digits).map_err(|_| ChunkedError::BadSize)?;
    if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ChunkedError::BadSize);
    }
    u64::from_str_radix(text, 16).map_err(|_| ChunkedError::BadSize)
}

impl ChunkedDecoder {
    /// A decoder at the start of a body.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Size,
            line: Vec::new(),
            trailer_bytes: 0,
        }
    }

    /// Whether the last chunk and its trailers have been read.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }

    /// Takes the next piece of input, appends the body bytes it carries to `out`, and says how many input bytes
    /// were used. Fewer than `input.len()` only when the body ended: the rest belongs to the next request.
    ///
    /// # Errors
    /// A [`ChunkedError`]; after one the decoder must not be used again.
    pub fn push(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<usize, ChunkedError> {
        let mut rest = input;
        while self.state != State::Done {
            let Some((first, after)) = rest.split_first() else {
                break;
            };
            rest = match self.state {
                State::Data(left) => self.take_data(left, rest, out),
                State::Size => {
                    self.size_byte(*first)?;
                    after
                }
                State::Trailer => {
                    self.trailer_byte(*first)?;
                    after
                }
                State::DataCr | State::DataLf => {
                    self.end_byte(*first)?;
                    after
                }
                State::Done => rest,
            };
        }
        Ok(input.len() - rest.len())
    }

    fn take_data<'i>(&mut self, left: u64, input: &'i [u8], out: &mut Vec<u8>) -> &'i [u8] {
        let take = usize::try_from(left).unwrap_or(usize::MAX).min(input.len());
        let (now, rest) = input.split_at(take);
        out.extend_from_slice(now);
        let left = left - take as u64;
        self.state = if left == 0 {
            State::DataCr
        } else {
            State::Data(left)
        };
        rest
    }

    fn size_byte(&mut self, b: u8) -> Result<(), ChunkedError> {
        if b != b'\n' {
            if self.line.len() >= MAX_SIZE_LINE {
                return Err(ChunkedError::BadSize);
            }
            self.line.push(b);
            return Ok(());
        }
        let size = parse_size(&self.line)?;
        self.line.clear();
        self.state = if size == 0 {
            State::Trailer
        } else {
            State::Data(size)
        };
        Ok(())
    }

    fn trailer_byte(&mut self, b: u8) -> Result<(), ChunkedError> {
        self.trailer_bytes += 1;
        if self.trailer_bytes > MAX_TRAILER_BYTES {
            return Err(ChunkedError::TrailersTooLong);
        }
        if b != b'\n' {
            // Only whether the line is empty matters; remember one byte of it.
            if b != b'\r' && self.line.is_empty() {
                self.line.push(b);
            }
            return Ok(());
        }
        if self.line.is_empty() {
            self.state = State::Done;
        }
        self.line.clear();
        Ok(())
    }

    fn end_byte(&mut self, b: u8) -> Result<(), ChunkedError> {
        self.state = match (self.state, b) {
            (State::DataCr, b'\r') => State::DataLf,
            (State::DataLf, b'\n') => State::Size,
            _ => return Err(ChunkedError::BadChunkEnd),
        };
        Ok(())
    }

    /// Call when the connection ends.
    ///
    /// # Errors
    /// [`ChunkedError::Truncated`] when the body had not ended.
    pub fn finish(&self) -> Result<(), ChunkedError> {
        if self.is_done() {
            Ok(())
        } else {
            Err(ChunkedError::Truncated)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(wire: &[u8]) -> Result<(Vec<u8>, usize, bool), ChunkedError> {
        let mut d = ChunkedDecoder::new();
        let mut out = Vec::new();
        let used = d.push(wire, &mut out)?;
        Ok((out, used, d.is_done()))
    }

    #[test]
    fn encodes() {
        let mut out = Vec::new();
        encode_chunk(b"hello", &mut out);
        encode_chunk(b"", &mut out);
        encode_chunk(&[b'x'; 26], &mut out);
        encode_last_chunk(&mut out);
        assert_eq!(
            out,
            b"5\r\nhello\r\n1a\r\nxxxxxxxxxxxxxxxxxxxxxxxxxx\r\n0\r\n\r\n"
        );
        assert_eq!(
            decode(&out).unwrap(),
            ([&b"hello"[..], &[b'x'; 26]].concat(), out.len(), true)
        );
    }

    #[test]
    fn extensions_trailers_and_what_follows() {
        let wire = b"4;ext=1\r\nWiki\r\n5 \r\npedia\r\n0\r\nX-Sum: 1\r\nY: 2\r\n\r\nGET /next";
        let (body, used, done) = decode(wire).unwrap();
        assert_eq!(body, b"Wikipedia");
        assert!(done);
        assert_eq!(&wire[used..], b"GET /next");
        // Upper-case hex, and a bare LF after a size.
        assert_eq!(
            decode(b"A\n0123456789\r\n0\r\n\r\n").unwrap().0,
            b"0123456789"
        );
    }

    #[test]
    fn refuses_bad_input() {
        for bad in [
            &b"x\r\n"[..],
            b"\r\n",
            b"-1\r\n",
            b"0x5\r\n",
            b"11111111111111111\r\n",
            b"5\r\nhelloXX",
            b"5\r\nhello\rX",
        ] {
            assert!(decode(bad).is_err(), "{:?}", String::from_utf8_lossy(bad));
        }
        assert_eq!(decode(&[b'1'; 300]), Err(ChunkedError::BadSize));
        let mut long = b"0\r\n".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_TRAILER_BYTES + 1));
        assert_eq!(decode(&long), Err(ChunkedError::TrailersTooLong));
        let mut d = ChunkedDecoder::new();
        let mut out = Vec::new();
        d.push(b"5\r\nhel", &mut out).unwrap();
        assert_eq!(d.finish(), Err(ChunkedError::Truncated));
        d.push(b"lo\r\n0\r\n\r\n", &mut out).unwrap();
        assert_eq!(d.finish(), Ok(()));
        assert_eq!(d.push(b"more", &mut out).unwrap(), 0);
    }

    #[test]
    fn a_huge_chunk_claim_costs_nothing() {
        let mut d = ChunkedDecoder::new();
        let mut out = Vec::new();
        d.push(b"ffffffffffffffff\r\nab", &mut out).unwrap();
        assert_eq!(out, b"ab");
        assert!(!d.is_done());
    }
}
