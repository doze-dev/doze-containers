//! The decoder of one direction of a connection (RFC 7541, 3 and 6).

use super::table::Table;
use super::{Field, Input, Malformed, huffman, int};

/// Decodes a peer's header blocks, in the order they arrive: the dynamic table lives across blocks.
#[derive(Debug)]
pub struct Decoder {
    table: Table,
    /// The table size this side allows (its SETTINGS_HEADER_TABLE_SIZE): a size update may not pass it.
    limit: usize,
}

impl Decoder {
    #[must_use]
    pub fn new(limit: usize) -> Decoder {
        Decoder {
            table: Table::new(limit),
            limit,
        }
    }

    /// The dynamic table's size, as RFC 7541 counts it.
    #[must_use]
    pub fn table_size(&self) -> usize {
        self.table.size()
    }

    /// Decodes one whole header block. The fields' names and values may come to `max_list` bytes in all (32
    /// are counted for each field, as SETTINGS_MAX_HEADER_LIST_SIZE does).
    ///
    /// # Errors
    /// Anything that is not HPACK, and a list over `max_list`. After an error the decoder must not be used:
    /// its table is no longer the peer's.
    // fuzz:parser fuzz_hpack
    pub fn decode(&mut self, block: &[u8], max_list: usize) -> Result<Vec<Field>, Malformed> {
        let mut input = Input(block);
        let mut fields = Vec::new();
        let mut room = max_list;
        while let Some(first) = input.peek() {
            let field = if first & 0x80 != 0 {
                let index = int::decode(&mut input, 7)?;
                let (name, value) = self.entry(index)?;
                Field::new(name, value)
            } else if first & 0x40 != 0 {
                let field = self.literal(&mut input, 6)?;
                self.table.insert(field.name.clone(), field.value.clone());
                field
            } else if first & 0x20 != 0 {
                if !fields.is_empty() {
                    return Err(Malformed("a table size update after a field"));
                }
                let size = usize::try_from(int::decode(&mut input, 5)?).unwrap_or(usize::MAX);
                if size > self.limit {
                    return Err(Malformed("a table size update over the setting"));
                }
                self.table.set_max(size);
                continue;
            } else {
                // Without indexing (0000) and never indexed (0001) read the same.
                self.literal(&mut input, 4)?
            };
            room = room
                .checked_sub(field.name.len() + field.value.len() + 32)
                .ok_or(Malformed("a header list over the limit"))?;
            fields.push(field);
        }
        Ok(fields)
    }

    fn entry(&self, index: u32) -> Result<(&[u8], &[u8]), Malformed> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.table.get(i))
            .ok_or(Malformed("an index outside the tables"))
    }

    fn literal(&self, input: &mut Input<'_>, prefix_bits: u8) -> Result<Field, Malformed> {
        let name = match int::decode(input, prefix_bits)? {
            0 => string(input)?,
            index => self.entry(index)?.0.to_vec(),
        };
        Ok(Field {
            name,
            value: string(input)?,
        })
    }
}

fn string(input: &mut Input<'_>) -> Result<Vec<u8>, Malformed> {
    let coded = input.peek().is_some_and(|b| b & 0x80 != 0);
    let len = usize::try_from(int::decode(input, 7)?).unwrap_or(usize::MAX);
    let bytes = input.take(len)?;
    if coded {
        huffman::decode(bytes)
    } else {
        Ok(bytes.to_vec())
    }
}
