//! An encoder with no table of its own: a field the static table holds whole is its index, any other is a
//! literal "without indexing" (its name by index where the static table has it), and no string is
//! Huffman-coded. A block is then a few bytes longer than it could be and never depends on another, so
//! blocks may be written in any order.

use super::table::static_index;
use super::{Field, int};

#[derive(Debug, Default)]
pub struct Encoder {
    /// The peer changed its SETTINGS_HEADER_TABLE_SIZE: the next block begins by setting our table to 0,
    /// which is at most whatever the peer allows (RFC 7541, 4.2).
    announce: bool,
}

impl Encoder {
    #[must_use]
    pub fn new() -> Encoder {
        Encoder::default()
    }

    /// The peer sent SETTINGS_HEADER_TABLE_SIZE.
    pub fn peer_table_size(&mut self, _size: u32) {
        self.announce = true;
    }

    /// One header block of `fields`, in their order.
    pub fn encode(&mut self, fields: &[Field], out: &mut Vec<u8>) {
        if std::mem::take(&mut self.announce) {
            out.push(0x20);
        }
        for field in fields {
            match static_index(&field.name, &field.value) {
                Some((index, true)) => int::encode(out, 7, 0x80, index),
                Some((index, false)) => {
                    int::encode(out, 4, 0, index);
                    string(out, &field.value);
                }
                None => {
                    out.push(0);
                    string(out, &field.name);
                    string(out, &field.value);
                }
            }
        }
    }
}

fn string(out: &mut Vec<u8>, bytes: &[u8]) {
    int::encode(out, 7, 0, bytes.len());
    out.extend_from_slice(bytes);
}
