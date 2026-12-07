//! HPACK (RFC 7541): the decoder a peer's header blocks need, whole (static and dynamic tables, Huffman), and
//! an encoder that keeps no table: every field goes out as an index into the static table or as a literal.

mod decode;
mod encode;
mod huffman;
mod huffman_table;
mod int;
mod static_table;
mod table;

pub use decode::Decoder;
pub use encode::Encoder;

/// One header field. Names and values are bytes: HTTP/2 does not make them text.
#[derive(Clone, PartialEq, Eq)]
pub struct Field {
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

impl Field {
    pub fn new(name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Field {
        Field {
            name: name.into(),
            value: value.into(),
        }
    }
}

impl std::fmt::Debug for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {}",
            String::from_utf8_lossy(&self.name),
            String::from_utf8_lossy(&self.value)
        )
    }
}

/// A header block that is not HPACK: the connection ends with COMPRESSION_ERROR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

/// The bytes still to read of a header block.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn byte(&mut self) -> Result<u8, Malformed> {
        let (&first, rest) = self
            .0
            .split_first()
            .ok_or(Malformed("a header block that ends early"))?;
        self.0 = rest;
        Ok(first)
    }

    fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let (taken, rest) = self
            .0
            .split_at_checked(n)
            .ok_or(Malformed("a string longer than its block"))?;
        self.0 = rest;
        Ok(taken)
    }
}
