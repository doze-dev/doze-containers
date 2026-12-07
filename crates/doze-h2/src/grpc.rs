//! gRPC over this crate's streams, as far as a relay that rewrites a message needs it: a stream's DATA cut into
//! whole messages ([`Messages`]), a message put back into DATA ([`frame`]), and protocol buffers read and written
//! field by field ([`proto`]), with no schema compiled in.
//!
//! A message on the wire is one byte that says whether it is compressed, four bytes of length (big-endian), and
//! the message. A compressed message is not read here: the relay passes it on as it came.

pub mod proto;

/// The length of a message's prefix.
pub const PREFIX_LEN: usize = 5;

/// One whole message of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The compressed flag (the stream's `grpc-encoding` says how).
    pub compressed: bool,
    pub bytes: Vec<u8>,
}

/// A message's length passed what the reader allows: the stream is to be reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLarge(pub usize);

/// A stream's DATA as whole messages: bytes go in as they arrive, in any cut, and each message comes out once
/// all of it is there. At most `most` bytes are held for one message.
#[derive(Debug)]
pub struct Messages {
    held: Vec<u8>,
    most: usize,
}

impl Messages {
    pub fn new(most: usize) -> Messages {
        Messages {
            held: Vec::new(),
            most,
        }
    }

    /// Takes `bytes` and appends every message they complete to `out`.
    ///
    /// # Errors
    /// [`TooLarge`]: a message says it is longer than `most`. Nothing more should be given after it.
    // fuzz:parser fuzz_grpc
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Message>) -> Result<(), TooLarge> {
        self.held.extend_from_slice(bytes);
        let mut at = 0;
        while let Some(prefix) = self.held.get(at..at + PREFIX_LEN) {
            let length = prefix
                .get(1..PREFIX_LEN)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map_or(0, u32::from_be_bytes);
            let length = usize::try_from(length).unwrap_or(usize::MAX);
            if length > self.most {
                self.held.clear();
                return Err(TooLarge(length));
            }
            let start = at + PREFIX_LEN;
            let Some(body) = self.held.get(start..start + length) else {
                break;
            };
            out.push(Message {
                compressed: prefix.first().is_some_and(|f| *f & 1 == 1),
                bytes: body.to_vec(),
            });
            at = start + length;
        }
        self.held.drain(..at);
        Ok(())
    }

    /// Whether part of a message is held: a stream that ends now ended inside a message.
    pub fn partial(&self) -> bool {
        !self.held.is_empty()
    }
}

/// A message as DATA: its prefix, then its bytes.
pub fn frame(message: &Message) -> Vec<u8> {
    let mut out = Vec::with_capacity(PREFIX_LEN + message.bytes.len());
    out.push(u8::from(message.compressed));
    let length = u32::try_from(message.bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&message.bytes);
    out
}

/// The value of header `name` among `fields`, the first if several.
pub fn header<'a>(fields: &'a [crate::Field], name: &[u8]) -> Option<&'a [u8]> {
    fields
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.value.as_slice())
}
